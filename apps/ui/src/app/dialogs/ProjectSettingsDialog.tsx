import { useEffect, useRef, useState } from "react";
import type { BoardView } from "../../bindings/BoardView";
import type { MemberRole } from "../../bindings/MemberRole";
import type { MemberView } from "../../bindings/MemberView";
import type { Tier } from "../../bindings/Tier";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { type Own, pickWaits, useModels } from "../models";
import { Dialog } from "../parts";
import {
  draftOf,
  expandInstanceNames,
  isCoordinator,
  LEADS_MOST,
  looksModelDerivedName,
  type MemberDraft,
  NAME_PREFIX,
  roleName,
  rolesOf,
  SLOT_INSTANCES_MOST,
  specOf,
  suggestedModelName,
  TAKING_ROLES,
  type TakingRole,
  takesTasks,
  TIERS,
} from "../projectForms";
import { type SlotCard, SlotGrid, slotWords } from "../SlotGrid";
import { harnessName } from "../words";
import { emptyDraft, MemberFields, nextName, OwnHands, RoleAndTier, useHarnesses } from "./MemberFields";
import { SpecsSection } from "./SpecsSection";
import { SwitchDialog } from "./SwitchDialog";

/** What a member runs on, as its leadership card and slot card say it. */
const runsOnLine = (member: MemberView) => {
  const model = member.modelName ?? member.model;
  return [
    harnessName(member.harness),
    model ? ` · ${model}` : " · its own model",
    member.effort ? ` · ${member.effort}` : "",
    member.args.length > 0 ? ` · its own arguments: ${member.args.join(" ")}` : "",
    member.switchingTo ? ` · switched to ${member.switchingTo} once its turn ends` : "",
  ].join("");
};

/** Exact board refusal reason when firing a taking member whose primary or backup still holds an open task (`members.rs:539-547`). */
function takingFireRefusal(board: BoardView, member: MemberView, backup: MemberView | null): string | null {
  const checked = backup ? [member, backup] : [member];
  for (const who of checked) {
    const held = board.tasks.find(
      (t) =>
        t.assignee === who.name &&
        (t.state === "queued" || t.state === "working" || t.state === "waiting" || t.state === "lined" || t.state === "done"),
    );
    if (held) {
      return `${who.name} holds ${held.id} still: a team member is taken off once what it holds is accepted`;
    }
  }
  return null;
}

/** Exact board refusal reason when firing the project's sole remaining coordinator (`members.rs:562-567`). */
function soleCoordinatorRefusal(member: MemberView): string {
  return `cannot remove ${member.name}: a project must keep at least one coordinator (add another lead or Chief first, or stop it with: cf4 team stop ${member.name})`;
}

/** A project's settings: Leadership (the Chief + Leads) at the top and role × tier slots below. */
export function ProjectSettingsDialog({
  bridge,
  board,
  onChanged,
  onRemove,
  onOpenSpecsDefaults,
  onRenamed,
  onClose,
}: {
  bridge: Bridge;
  board: BoardView;
  onChanged: () => void;
  onRemove?: (() => void) | undefined;
  onOpenSpecsDefaults?: (() => void) | undefined;
  onRenamed?: ((from: string, to: string) => void) | undefined;
  onClose: () => void;
}) {
  const { harnesses, problem: harnessProblem } = useHarnesses(bridge);
  const models = useModels(bridge, harnesses);
  const project = board.project;
  // The Chief, the leads, Counsel, then by role and tier, the most critical first.
  const order = (member: MemberView) =>
    member.role === "chief"
      ? 0
      : member.role === "lead"
        ? 1
        : member.role === "counsel"
          ? 2
          : 3 + TAKING_ROLES.findIndex((one) => one.role === member.role) * 4 + TIERS.indexOf(member.tier ?? "standard");
  const members = [...board.members].sort((a, b) => order(a) - order(b));
  const chief = members.find((member) => member.role === "chief") ?? null;
  const leads = members.filter((member) => member.role === "lead");
  const counsel = members.find((member) => member.role === "counsel") ?? null;
  const coordinators = members.filter((member) => isCoordinator(member.role));
  const [confirmFireCounsel, setConfirmFireCounsel] = useState(false);
  const backupOf = (name: string) => board.members.find((member) => member.backupOf === name) ?? null;

  const cards: SlotCard[] = members
    .filter((member) => takesTasks(member.role) && member.backupOf === null)
    .flatMap((member) => {
      const roles = rolesOf(member).filter(takesTasks) as TakingRole[];
      const backup = backupOf(member.name);
      const fireDisabledReason = takingFireRefusal(board, member, backup);
      const activeTask = board.tasks.find(
        (t) =>
          t.assignee === member.name &&
          t.state !== "backlog" &&
          t.state !== "lined" &&
          t.state !== "finished" &&
          t.state !== "checked" &&
          t.state !== "reopened" &&
          t.state !== "cancelled",
      );
      const state = activeTask
        ? member.held
          ? `busy on ${activeTask.id} (${member.held})`
          : `busy on ${activeTask.id}`
        : member.stopped
          ? "paused by person"
          : member.cooldownReason
            ? `cooling down (${member.cooldownReason})`
            : "available";
      return roles.map((role) => ({
        name: member.name,
        role,
        tier: role === "designer" ? null : member.tier,
        own: role === roles[0],
        runsOn: runsOnLine(member),
        state,
        backup: backup?.name ?? null,
        cooldown: member.cooldownReason ?? null,
        fireDisabledReason,
      }));
    });

  // The member whose form is open (`member === null` when hiring); one opened from a slot expands in its role's row.
  const [open, setOpen] = useState<{
    member: string | null;
    draft: MemberDraft;
    role: MemberRole;
    backupOf?: string;
    slotRole?: TakingRole;
    slotTier?: Tier | null;
    count?: number;
    nameTouched?: boolean;
    initialRuns?: { harness: string; model: string; effort: string };
  } | null>(null);
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  const [said, setSaid] = useState<{ where: "leadership" | "slots"; text: string } | null>(null);
  // Tracks whether any team-composition edit succeeded while settings were open so coordinators
  // (Chief + active leads) receive one coalesced notice when the dialog closes, not per move.
  const teamMutated = useRef(false);
  const flushRef = useRef({ bridge, slug: project.slug });
  flushRef.current = { bridge, slug: project.slug };
  const flushTeamNotice = () => {
    if (!teamMutated.current) {
      return;
    }
    teamMutated.current = false;
    void ask(flushRef.current.bridge, flushRef.current.slug, { call: "teamNotify" });
  };
  const closeAndNotify = () => {
    flushTeamNotice();
    onClose();
  };
  useEffect(() => () => flushTeamNotice(), []);

  const openForm = (next: typeof open) => {
    setFiringCoord(null);
    setRefusal(null);
    setSaid(null);
    setOpen(
      next
        ? {
            ...next,
            nameTouched: false,
            initialRuns: { harness: next.draft.harness, model: next.draft.model, effort: next.draft.effort },
          }
        : null,
    );
  };
  const setDraft = (draft: MemberDraft) =>
    setOpen((was) => {
      if (!was) {
        return null;
      }
      const editingTaking = was.member !== null && takesTasks(was.role);
      const runsChanged =
        draft.harness !== was.draft.harness || draft.model !== was.draft.model || draft.effort !== was.draft.effort;
      const baseRuns = was.initialRuns ?? { harness: was.draft.harness, model: was.draft.model, effort: was.draft.effort };
      if (
        editingTaking &&
        !was.nameTouched &&
        runsChanged &&
        looksModelDerivedName(was.draft.name, baseRuns.harness, baseRuns.model, baseRuns.effort)
      ) {
        const editingBackup = board.members.some((member) => member.name === was.member && member.backupOf !== null);
        const otherTaken = board.members.filter((member) => member.name !== was.member).map((member) => member.name);
        const autoName = suggestedModelName(draft.harness, draft.model, draft.effort, otherTaken, { backup: editingBackup });
        if (autoName) {
          return { ...was, draft: { ...draft, name: autoName } };
        }
      }
      return { ...was, draft };
    });

  const ownOf = (name: string | null): Own => {
    const member = board.members.find((one) => one.name === name);
    return member ? { harness: member.harness, model: member.modelName ?? member.model ?? "", effort: member.effort ?? "", read: null } : null;
  };
  const waits = open && !(takesTasks(open.role) && open.draft.role === "designer") ? pickWaits(open.draft, models.reads[open.draft.harness], ownOf(open.member)) : null;

  // The Chief or a lead whose Switch is being asked for.
  const [switching, setSwitching] = useState<string | null>(null);
  const switchingMember = board.members.find((member) => member.name === switching);
  // Coordinator being fired with explicit handover target (`LEAD-15`).
  const [firingCoord, setFiringCoord] = useState<{ name: string; handoverTo: string } | null>(null);

  const confirmFireCoordinator = async () => {
    if (!firingCoord) {
      return;
    }
    setBusy(true);
    setRefusal(null);
    setSaid(null);
    const call: Parameters<typeof ask>[2] = firingCoord.handoverTo
      ? { call: "memberRemove", name: firingCoord.name, handover_to: firingCoord.handoverTo }
      : { call: "memberRemove", name: firingCoord.name };
    const answer = await ask(bridge, project.slug, call);
    setBusy(false);
    if (!answer.ok) {
      setRefusal(answer.why);
      return;
    }
    if (answer.reply.reply === "memberRemoved" && answer.reply.handed_over_to) {
      const tasks = answer.reply.handed_over_tasks;
      const msgs = answer.reply.handed_over_messages;
      setSaid({
        where: "leadership",
        text: `${firingCoord.name} is fired; open work handed over to @${answer.reply.handed_over_to} (${tasks} task${tasks === 1 ? "" : "s"}, ${msgs} message${msgs === 1 ? "" : "s"}).`,
      });
    } else {
      setSaid({ where: "leadership", text: `${firingCoord.name} is fired.` });
    }
    teamMutated.current = true;
    setFiringCoord(null);
    onChanged();
  };

  const save = async () => {
    if (!open || waits) {
      return;
    }
    setBusy(true);
    setRefusal(null);
    setSaid(null);
    const spec = specOf(
      open.draft,
      takesTasks(open.role)
        ? "taking"
        : open.role === "chief"
          ? "chief"
          : open.role === "counsel"
            ? "counsel"
            : "lead",
    );
    if (open.member === null && open.backupOf === undefined && hireCount > 1) {
      const targetNames = expandInstanceNames(spec.name, hireCount, board.members.map((member) => member.name));
      const hired: string[] = [];
      for (const targetName of targetNames) {
        const step = await ask(bridge, project.slug, {
          call: "memberAdd",
          name: targetName,
          role: spec.role,
          tier: spec.tier,
          harness: spec.harness,
          model: spec.model,
          effort: spec.effort,
          read: spec.read,
          args: spec.args,
        });
        if (!step.ok) {
          setBusy(false);
          if (hired.length > 0) {
            teamMutated.current = true;
            onChanged();
            setRefusal(`Hired ${hired.map((n) => `@${n}`).join(", ")}, then stopped at @${targetName}: ${step.why}`);
          } else {
            setRefusal(step.why);
          }
          return;
        }
        hired.push(targetName);
      }
      teamMutated.current = true;
      setBusy(false);
      setSaid({
        where: open.slotRole ? "slots" : "leadership",
        text: `Hired ${hired.length} instances: ${hired.map((n) => `@${n}`).join(", ")}.`,
      });
      setOpen(null);
      onChanged();
      return;
    }
    const answer =
      open.backupOf !== undefined
        ? await ask(bridge, project.slug, {
            call: "memberBackup",
            of: open.backupOf,
            name: spec.name,
            harness: spec.harness,
            model: spec.model,
            effort: spec.effort,
            read: spec.read,
            args: spec.args,
          })
        : open.member === null
          ? await ask(bridge, project.slug, {
              call: "memberAdd",
              name: spec.name,
              role: spec.role,
              tier: spec.tier,
              harness: spec.harness,
              model: spec.model,
              effort: spec.effort,
              read: spec.read,
              args: spec.args,
              // Pass own_hands atomically on coordinator hire so its auto-started terminal receives it immediately.
              ...(isCoordinator(open.role) ? { own_hands: spec.ownHands } : {}),
            })
          : await ask(bridge, project.slug, {
              call: "memberChange",
              name: open.member,
              ...(spec.name !== "" && spec.name !== open.member ? { new_name: spec.name } : {}),
              harness: spec.harness,
              model: spec.model,
              effort: spec.effort,
              read: spec.read,
              args: spec.args,
            });
    if (!answer.ok) {
      setBusy(false);
      setRefusal(answer.why);
      return;
    }
    const where: "leadership" | "slots" = open.slotRole ? "slots" : "leadership";
    const was = board.members.find((member) => member.name === open.member);
    const effectiveName =
      open.member !== null && answer.reply.reply === "memberChanged" ? answer.reply.member.name : open.member;
    const renamedFrom = open.member !== null && effectiveName !== null && effectiveName !== open.member ? open.member : null;
    if (renamedFrom !== null && effectiveName !== null) {
      onRenamed?.(renamedFrom, effectiveName);
      teamMutated.current = true;
    }
    if (
      open.backupOf !== undefined ||
      open.member === null ||
      (was !== undefined &&
        (was.harness !== spec.harness ||
          (was.modelName ?? was.model ?? null) !== spec.model ||
          (was.effort ?? null) !== spec.effort))
    ) {
      teamMutated.current = true;
    }
    // A member's tier, when edited to another tier.
    if (effectiveName !== null && was?.backupOf === null && spec.tier !== null && spec.tier !== (was.tier ?? null)) {
      const tier = await ask(bridge, project.slug, { call: "memberTier", name: effectiveName, tier: spec.tier });
      if (!tier.ok) {
        setBusy(false);
        setRefusal(tier.why);
        // `memberChange` already committed above; refresh so the UI shows what saved.
        onChanged();
        return;
      }
      teamMutated.current = true;
    }
    // A Chief's or lead's own_hands when edited on an existing coordinator.
    if (effectiveName !== null && isCoordinator(open.role) && spec.ownHands !== (was?.ownHands ?? false)) {
      const hands = await ask(bridge, project.slug, { call: "memberHands", name: effectiveName, own_hands: spec.ownHands });
      if (!hands.ok) {
        setBusy(false);
        setRefusal(hands.why);
        // `memberChange` already committed above; refresh so the UI shows what saved.
        onChanged();
        return;
      }
    }
    setBusy(false);
    if (answer.reply.reply === "memberChanged") {
      const now = answer.reply.member;
      const on = [harnessName(now.harness), now.modelName ?? now.model, now.effort].filter(Boolean).join(" · ");
      const renameNote = renamedFrom ? ` (renamed from @${renamedFrom})` : "";
      setSaid({
        where,
        text: now.restartsAtRest
          ? `${now.name}${renameNote} runs on ${on}: its terminal is started again on its own conversation as soon as it is at rest (between turns, nothing being told to it, nobody typing in it).`
          : `${now.name}${renameNote} runs on ${on} from its next start.${now.running ? " The terminal it has now goes on as it was started: Stop it and Start it to change it now." : ""}`,
      });
    } else if (answer.reply.reply === "member") {
      const now = answer.reply.member;
      setSaid({
        where,
        text: now.backupOf ? `${now.name} is ${now.backupOf}'s backup: it takes ${now.backupOf}'s tasks only when ${now.backupOf} cannot run them.` : `${now.name} is on the board.`,
      });
    }
    setOpen(null);
    onChanged();
  };

  // One act on the board from a slot: what it did is said, or what was refused.
  const actOn = async (call: Parameters<typeof ask>[2], done: string) => {
    setRefusal(null);
    setSaid(null);
    const answer = await ask(bridge, project.slug, call);
    if (!answer.ok) {
      setRefusal(answer.why);
      return;
    }
    if (call.call === "memberRemove") {
      teamMutated.current = true;
    }
    setSaid({ where: "slots", text: done });
    onChanged();
  };

  const fireFromSlot = (card: SlotCard) => {
    void actOn({ call: "memberRemove", name: card.name }, `${card.name} is fired.`);
  };

  const editFromSlot = (name: string) => {
    const member = board.members.find((one) => one.name === name);
    if (member) {
      const slotRole = rolesOf(member)[0] as TakingRole;
      openForm({ member: name, draft: draftOf(member), role: member.role, slotRole, slotTier: member.tier });
    }
  };

  const backupFromSlot = (name: string, what: "add" | "change" | "remove") => {
    const member = board.members.find((one) => one.name === name);
    const backup = backupOf(name);
    if (!member) {
      return;
    }
    const slotRole = rolesOf(member)[0] as TakingRole;
    if (what === "add") {
      openForm({ member: null, draft: { ...emptyDraft(`${name}-backup`.slice(0, 32)), role: slotRole }, role: member.role, backupOf: name, slotRole, slotTier: member.tier });
    } else if (backup && what === "change") {
      openForm({ member: backup.name, draft: draftOf(backup), role: backup.role, slotRole, slotTier: member.tier });
    } else if (backup) {
      void actOn({ call: "memberRemove", name: backup.name }, `${backup.name} is fired.`);
    }
  };

  const isBackup = open !== null && (open.backupOf !== undefined || board.members.some((member) => member.name === open.member && member.backupOf !== null));
  const isHiringTieredSlot =
    open !== null && open.member === null && open.backupOf === undefined && open.slotRole !== undefined && open.slotRole !== "designer";
  const existingInOpenSlot = isHiringTieredSlot
    ? board.members.filter((member) => member.backupOf === null && member.role === open.slotRole && member.tier === (open.slotTier ?? null)).length
    : 0;
  const maxHireCount = isHiringTieredSlot ? Math.max(1, SLOT_INSTANCES_MOST - existingInOpenSlot) : 1;
  const hireCount = isHiringTieredSlot ? Math.max(1, Math.min(maxHireCount, open.count ?? 1)) : 1;
  const hirePreviewNames =
    isHiringTieredSlot && hireCount > 1
      ? expandInstanceNames(open.draft.name, hireCount, board.members.map((member) => member.name))
      : [];
  const about = open === null ? "" : open.backupOf !== undefined ? `the backup of ${open.backupOf}` : (open.member ?? "the new team member");
  const openSlotLabel =
    open !== null && takesTasks(open.role) && !isBackup
      ? slotWords(open.draft.role, open.draft.role === "designer" || open.draft.tier === "" ? null : (open.draft.tier as Tier))
      : null;

  const form = open ? (
    <form
      className="staff-add"
      onSubmit={(event) => {
        event.preventDefault();
        void save();
      }}
    >
      <div className="staff-add-head">
        <span className="staff-add-title">
          {open.backupOf !== undefined
            ? `Backup for ${open.backupOf}`
            : open.member === null
              ? open.role === "chief"
                ? "Hire Chief"
                : open.role === "lead"
                  ? "Hire Lead"
                  : open.role === "counsel"
                    ? "Hire Counsel"
                    : `Hire ${openSlotLabel ?? roleName(open.draft.role)}`
              : `Edit ${open.member}`}
        </span>
        {open.member === null && openSlotLabel ? <span className="slot-badge">Slot: {openSlotLabel}</span> : null}
        {open.member !== null && takesTasks(open.role) && !isBackup ? <span className="slot-badge">Role: {roleName(open.draft.role)}</span> : null}
      </div>
      {open.member === null ? (
        <>
          <label>
            Name
            <input
              aria-label={open.backupOf !== undefined ? `Name of the backup of ${open.backupOf}` : "Name of the team member"}
              value={open.draft.name}
              onChange={(event) =>
                setOpen((was) => (was ? { ...was, nameTouched: true, draft: { ...was.draft, name: event.target.value } } : null))
              }
              required
              autoComplete="off"
              spellCheck={false}
              autoFocus
            />
          </label>
          {isHiringTieredSlot && maxHireCount > 1 ? (
            <div className="slot-count-field">
              <span>Instances</span>
              <div className="slot-count-picker" role="group" aria-label="Instances to hire">
                {Array.from({ length: maxHireCount }, (_, idx) => idx + 1).map((n) => (
                  <button
                    key={n}
                    type="button"
                    className="slot-count-btn"
                    aria-pressed={hireCount === n}
                    onClick={() => setOpen((was) => (was ? { ...was, count: n } : null))}
                  >
                    {n}×
                  </button>
                ))}
              </div>
            </div>
          ) : null}
        </>
      ) : takesTasks(open.role) ? (
        (() => {
          const otherTaken = board.members.filter((member) => member.name !== open.member).map((member) => member.name);
          const modelSuggestion = suggestedModelName(open.draft.harness, open.draft.model, open.draft.effort, otherTaken, {
            backup: isBackup,
          });
          return (
            <label>
              Name
              <span className="name-edit-row">
                <input
                  aria-label={`Name for ${about}`}
                  value={open.draft.name}
                  onChange={(event) =>
                    setOpen((was) => (was ? { ...was, nameTouched: true, draft: { ...was.draft, name: event.target.value } } : null))
                  }
                  required
                  autoComplete="off"
                  spellCheck={false}
                />
                {modelSuggestion && open.draft.name !== modelSuggestion ? (
                  <button
                    type="button"
                    className="quiet-button name-suggest-btn"
                    title={`Rename to @${modelSuggestion}`}
                    onClick={() =>
                      setOpen((was) => (was ? { ...was, nameTouched: false, draft: { ...was.draft, name: modelSuggestion } } : null))
                    }
                  >
                    Use model name
                  </button>
                ) : null}
              </span>
            </label>
          );
        })()
      ) : null}
      {open.member !== null && takesTasks(open.role) && !isBackup ? (
        <RoleAndTier draft={open.draft} onChange={setDraft} about={about} tierOnly />
      ) : null}
      <MemberFields
        draft={open.draft}
        harnesses={harnesses}
        models={models}
        onChange={setDraft}
        about={about}
        fresh={open.member === null}
        harnessLocked={open.member !== null && !takesTasks(open.role)}
        designer={takesTasks(open.role) && open.draft.role === "designer" && !isBackup}
        key={open.member ?? open.backupOf ?? `${open.role}:${open.slotTier ?? ""}`}
      />
      {hirePreviewNames.length > 1 ? (
        <p className="dialog-note slot-names-preview">Creates: {hirePreviewNames.map((n) => `@${n}`).join(", ")}</p>
      ) : null}
      {open.member !== null && !takesTasks(open.role) ? (
        <p className="dialog-note">
          Another model of its harness: picked here, and its terminal is started again on its conversation once it is at rest. Another harness is a{" "}
          <button type="button" className="quiet-button" onClick={() => setSwitching(open.member)}>
            Switch
          </button>
        </p>
      ) : null}
      {isCoordinator(open.role) ? <OwnHands draft={open.draft} onChange={setDraft} about={about} /> : null}
      {open.role === "counsel" ? (
        <p className="dialog-help">Read-only advisor: inspects board, history, and live terminals; messages to Chief or leads wait for your approval.</p>
      ) : null}
      {waits ? (
        <p className="dialog-note model-wait" role="status">
          {waits[0]?.toUpperCase()}
          {waits.slice(1)}
        </p>
      ) : null}
      {refusal ? (
        <p className="dialog-refusal" role="alert">
          {refusal}
        </p>
      ) : null}
      <div className="staff-add-actions">
        <button type="submit" className="primary-button" disabled={busy || waits !== null}>
          {busy ? (open.member === null ? "Hiring…" : "Saving…") : open.member === null ? (hireCount > 1 ? `Hire ${hireCount}×` : "Hire") : "Save"}
        </button>
        <button
          type="button"
          className="quiet-button"
          onClick={() => {
            setRefusal(null);
            setOpen(null);
          }}
        >
          Cancel
        </button>
      </div>
    </form>
  ) : null;

  const coordStatus = (member: MemberView) => (member.running ? "running" : member.stopped ? "paused by person" : "not started");
  const startFireCoord = (member: MemberView) => {
    const fallback = coordinators.find((c) => c.name !== member.name)?.name ?? "";
    setOpen(null);
    setRefusal(null);
    setFiringCoord({ name: member.name, handoverTo: fallback });
  };

  return (
    <Dialog kind="wide" labelledBy="project-settings-title" onClose={closeAndNotify}>
      <div className="dialog-form">
        <div className="dialog-header">
          <h2 id="project-settings-title">Project settings</h2>
          <p className="dialog-help">
            {project.name}, in {project.dir}. Its name and its description are changed from its menu in the list of projects: right-click it there.
          </p>
        </div>
        <fieldset className="project-section">
          <legend>Leadership</legend>
          <p className="dialog-help">
            The Chief and up to {LEADS_MOST} leads coordinate the project; one optional Counsel advises only you (read-only, approval-gated messages to Chief or leads). Hiring starts its terminal immediately unless the project is paused.
          </p>
          {leads.length > LEADS_MOST ? (
            <p className="dialog-note" role="status">
              This project keeps {leads.length} grandfathered leads from an earlier version. New hires are capped at {LEADS_MOST} leads plus 1 Counsel.
            </p>
          ) : null}
          <div className="leadership-grid">
            {chief ? (
              <div className="leader-card" data-role="chief" data-member={chief.name}>
                <div className="leader-card-head">
                  <div className="leader-card-title">
                    <span className="member-name">Chief of Staff</span>
                    <span className="leader-badge">the Chief</span>
                  </div>
                  <button
                    type="button"
                    className="slot-fire"
                    aria-label={`Fire ${chief.name}`}
                    disabled={coordinators.length <= 1}
                    title={coordinators.length <= 1 ? soleCoordinatorRefusal(chief) : `Fire ${chief.name}`}
                    onClick={() => startFireCoord(chief)}
                  >
                    Fire Chief
                  </button>
                </div>
                <span className="member-meta">
                  @{chief.name}
                  {chief.ownHands ? " · own hands" : ""}
                </span>
                <span className="member-meta">{runsOnLine(chief)}</span>
                <span className="member-meta">{coordStatus(chief)}</span>
                <span className="slot-tools">
                  <button
                    type="button"
                    className="quiet-button"
                    aria-label={`Edit ${chief.name}`}
                    onClick={() => openForm({ member: chief.name, draft: draftOf(chief), role: chief.role })}
                  >
                    Edit
                  </button>
                  <button type="button" className="quiet-button" aria-label={`Switch ${chief.name}`} onClick={() => setSwitching(chief.name)}>
                    Switch
                  </button>
                </span>
              </div>
            ) : (
              <div className="leader-empty" data-role="chief">
                <span className="leader-empty-label">the Chief</span>
                <button
                  type="button"
                  className="quiet-button"
                  onClick={() => openForm({ member: null, draft: emptyDraft("chief"), role: "chief" })}
                >
                  Hire Chief
                </button>
              </div>
            )}
            {leads.map((lead, idx) => (
              <div key={lead.name} className="leader-card" data-role="lead" data-lead-index={idx} data-member={lead.name}>
                <div className="leader-card-head">
                  <div className="leader-card-title">
                    <span className="member-name">@{lead.name}</span>
                    <span className="leader-badge">Lead {idx + 1}</span>
                  </div>
                  <button
                    type="button"
                    className="slot-fire"
                    aria-label={`Fire ${lead.name}`}
                    disabled={coordinators.length <= 1}
                    title={coordinators.length <= 1 ? soleCoordinatorRefusal(lead) : `Fire @${lead.name}`}
                    onClick={() => startFireCoord(lead)}
                  >
                    Fire Lead
                  </button>
                </div>
                <span className="member-meta">
                  lead{lead.ownHands ? " · own hands" : ""}
                </span>
                <span className="member-meta">{runsOnLine(lead)}</span>
                <span className="member-meta">{coordStatus(lead)}</span>
                <span className="slot-tools">
                  <button
                    type="button"
                    className="quiet-button"
                    aria-label={`Edit ${lead.name}`}
                    onClick={() => openForm({ member: lead.name, draft: draftOf(lead), role: lead.role })}
                  >
                    Edit
                  </button>
                  <button type="button" className="quiet-button" aria-label={`Switch ${lead.name}`} onClick={() => setSwitching(lead.name)}>
                    Switch
                  </button>
                </span>
              </div>
            ))}
            {leads.length < LEADS_MOST ? (
              <div className="leader-empty" data-role="lead">
                <span className="leader-empty-label">Lead</span>
                <button
                  type="button"
                  className="quiet-button"
                  onClick={() =>
                    openForm({ member: null, draft: emptyDraft(nextName("lead", members.map((member) => member.name))), role: "lead" })
                  }
                >
                  Hire Lead
                </button>
              </div>
            ) : null}
            {counsel ? (
              <div className="leader-card" data-role="counsel" data-member={counsel.name}>
                <div className="leader-card-head">
                  <div className="leader-card-title">
                    <span className="member-name">@{counsel.name}</span>
                    <span className="leader-badge">Counsel</span>
                  </div>
                  <button
                    type="button"
                    className="slot-fire"
                    aria-label={`Fire ${counsel.name}`}
                    onClick={() => setConfirmFireCounsel(true)}
                  >
                    Fire Counsel
                  </button>
                </div>
                <span className="member-meta">your advisor · read-only · approval-gated</span>
                <span className="member-meta">{runsOnLine(counsel)}</span>
                <span className="member-meta">{coordStatus(counsel)}</span>
                {confirmFireCounsel ? (
                  <div className="slot-fire-confirm" role="group" aria-label={`Confirm firing ${counsel.name}`}>
                    <span>Fire @{counsel.name}? Any pending drafts will be declined.</span>
                    <button
                      type="button"
                      className="danger-button"
                      aria-label={`Confirm fire ${counsel.name}`}
                      onClick={() => {
                        setConfirmFireCounsel(false);
                        void actOn({ call: "memberRemove", name: counsel.name }, `Removed @${counsel.name} (Counsel).`);
                      }}
                    >
                      Yes, fire
                    </button>
                    <button type="button" className="quiet-button" onClick={() => setConfirmFireCounsel(false)}>
                      Cancel
                    </button>
                  </div>
                ) : (
                  <span className="slot-tools">
                    <button
                      type="button"
                      className="quiet-button"
                      aria-label={`Edit ${counsel.name}`}
                      onClick={() => openForm({ member: counsel.name, draft: draftOf(counsel), role: counsel.role })}
                    >
                      Edit
                    </button>
                    <button type="button" className="quiet-button" aria-label={`Switch ${counsel.name}`} onClick={() => setSwitching(counsel.name)}>
                      Switch
                    </button>
                  </span>
                )}
              </div>
            ) : (
              <div className="leader-empty" data-role="counsel">
                <span className="leader-empty-label">Counsel (your advisor)</span>
                <button
                  type="button"
                  className="quiet-button"
                  onClick={() =>
                    openForm({
                      member: null,
                      draft: emptyDraft(members.some((m) => m.name === "counsel") ? nextName("counsel", members.map((m) => m.name)) : "counsel"),
                      role: "counsel",
                    })
                  }
                >
                  Hire Counsel
                </button>
              </div>
            )}
          </div>
          {open && !open.slotRole ? form : null}
          {firingCoord ? (
            <form
              className="staff-add"
              onSubmit={(event) => {
                event.preventDefault();
                void confirmFireCoordinator();
              }}
            >
              <span className="staff-add-title">Fire {firingCoord.name}</span>
              <p className="dialog-help">
                Any open or reopened features, delegated tasks, unread messages, and unanswered questions move atomically to the coordinator you pick.
              </p>
              <label>
                Hand over open work to
                <select
                  aria-label={`Hand over work from ${firingCoord.name} to`}
                  value={firingCoord.handoverTo}
                  onChange={(event) => setFiringCoord({ ...firingCoord, handoverTo: event.target.value })}
                >
                  {coordinators
                    .filter((c) => c.name !== firingCoord.name)
                    .map((c) => (
                      <option key={c.name} value={c.name}>
                        @{c.name} ({c.role})
                      </option>
                    ))}
                </select>
              </label>
              {refusal ? (
                <p className="dialog-refusal" role="alert">
                  {refusal}
                </p>
              ) : null}
              <div className="staff-add-actions">
                <button type="submit" className="danger-button" disabled={busy} aria-label={`Confirm firing ${firingCoord.name}`}>
                  Confirm fire
                </button>
                <button
                  type="button"
                  className="quiet-button"
                  onClick={() => {
                    setRefusal(null);
                    setFiringCoord(null);
                  }}
                >
                  Cancel
                </button>
              </div>
            </form>
          ) : null}
          {said?.where === "leadership" ? (
            <p className="dialog-note" role="status">
              {said.text}
            </p>
          ) : null}
        </fieldset>
        <fieldset className="project-section">
          <legend>Team slots</legend>
          <p className="dialog-help">
            Each role and tier slot holds up to {SLOT_INSTANCES_MOST} parallel instances (1 for image designer). Each instance runs one active task at a time; routed tasks fan out across free instances automatically and wait in FIFO line when all are busy. A backup takes its member&apos;s task only when the member cannot run it.
          </p>
          <SlotGrid
            cards={cards}
            forms={open?.slotRole ? { [open.slotRole]: { content: form, tier: open.slotTier } } : {}}
            confirmFire
            onHire={(role, tier) =>
              openForm({
                member: null,
                draft: { ...emptyDraft(nextName(NAME_PREFIX[role], board.members.map((member) => member.name))), role, tier: tier ?? "" },
                role,
                slotRole: role,
                slotTier: tier,
                count: 1,
              })
            }
            onFire={fireFromSlot}
            onEdit={editFromSlot}
            onBackup={backupFromSlot}
            onTryAgain={(name) => void actOn({ call: "memberStart", name }, `${name} is ready to take tasks again.`)}
          />
          {said?.where === "slots" ? (
            <p className="dialog-note" role="status">
              {said.text}
            </p>
          ) : null}
          {refusal && !open && !firingCoord ? (
            <p className="dialog-refusal" role="alert">
              {refusal}
            </p>
          ) : null}
          {harnessProblem ? (
            <p className="dialog-refusal" role="alert">
              {harnessProblem}
            </p>
          ) : null}
        </fieldset>
        <SpecsSection
          bridge={bridge}
          initial={project.specs}
          projectSlug={project.slug}
          hasRunningCoordinator={board.members.some((m) => (m.role === "chief" || m.role === "lead") && m.running)}
          onSaved={onChanged}
          onOpenAppDefaults={onOpenSpecsDefaults}
        />
        <div className="dialog-actions">
          {onRemove ? (
            <button
              type="button"
              className="danger-button"
              onClick={() => {
                teamMutated.current = false;
                onRemove();
              }}
            >
              Remove project…
            </button>
          ) : null}
          <button type="button" className="quiet-button" onClick={closeAndNotify}>
            Close
          </button>
        </div>
      </div>
      {switchingMember ? (
        <SwitchDialog
          bridge={bridge}
          project={project.slug}
          member={switchingMember}
          onSaid={(words) => {
            setSaid({ where: "leadership", text: words });
            setOpen(null);
            onChanged();
          }}
          onClose={() => setSwitching(null)}
        />
      ) : null}
    </Dialog>
  );
}
