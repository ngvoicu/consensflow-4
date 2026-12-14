import { useEffect, useRef, useState } from "react";
import type { BoardView } from "../../bindings/BoardView";
import type { MemberRole } from "../../bindings/MemberRole";
import type { MemberView } from "../../bindings/MemberView";
import type { Tier } from "../../bindings/Tier";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { Cooldowns, LimitLines, TryAgain } from "../Cooldowns";
import { useCooldownNow } from "../hooks";
import { type Own, pickWaits, useModels } from "../models";
import { Dialog } from "../parts";
import {
  COUNSEL_CAP,
  designerHarness,
  draftOf,
  expandInstanceNames,
  hasOwnHands,
  hasTier,
  hireCountFor,
  looksModelDerivedName,
  type MemberDraft,
  NAME_PREFIX,
  nextCounselName,
  nextName,
  outlivesTasks,
  roleName,
  SLOT_INSTANCES_MOST,
  SLOT_ROLES,
  slotCap,
  type SlotRole,
  specOf,
  suggestedModelName,
  takesTasks,
  TIERS,
} from "../projectForms";
import { InstanceCount, type SlotCard, SlotGrid, slotWords } from "../SlotGrid";
import { harnessName, limitWords, type MoveWords, movesWords, restartPending, seatSwitchWords, stoppedOrStartedBut, triedAgainWords } from "../words";
import { emptyDraft, MemberFields, OwnHands, RoleAndTier, useHarnesses } from "./MemberFields";
import { SpecsSection } from "./SpecsSection";
import { SwitchDialog } from "./SwitchDialog";


const runsOnLine = (member: MemberView) => {
  const model = member.modelName ?? member.model;
  return [
    harnessName(member.harness),
    model ? ` · ${model}` : " · default model",
    member.effort ? ` · ${member.effort}` : "",
    member.args.length > 0 ? ` · args: ${member.args.join(" ")}` : "",
    member.switchingTo ? ` · switching to ${member.switchingTo} after turn` : "",
  ].join("");
};

function takingFireRefusal(board: BoardView, member: MemberView, backup: MemberView | null): string | null {
  const checked = backup ? [member, backup] : [member];
  for (const who of checked) {
    const held = board.tasks.find(
      (t) =>
        t.assignee === who.name &&
        (t.state === "queued" || t.state === "working" || t.state === "waiting" || t.state === "lined" || t.state === "done"),
    );
    if (held) {
      return `${who.name} still holds ${held.id}: accept or cancel it before firing`;
    }
  }
  return null;
}

/**
 * Project settings dialog: Leadership (mandatory Chief + 0..2 Counsels) and Team slots
 * (`1×–5×` tier-less Leads with backups first, then task-taking roles).
 */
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
  // Clock times, so nothing counts down: drawn again once, as a board pause of a member or a slot ends.
  const nowMs = useCooldownNow(board.members, board.tasks);
  // Try again from the host's facts, while the member can be started at all: not in a paused
  // project, not after the person's Stop, and not while a stop of its terminal is unconfirmed.
  const retryOf = (who: MemberView | null) =>
    who && !project.paused && !who.stopped && !restartPending(who) ? (limitWords(who, nowMs)?.retry ?? null) : null;
  const order = (member: MemberView) =>
    member.role === "chief"
      ? 0
      : member.role === "counsel"
        ? 1
        : 2 + SLOT_ROLES.findIndex((one) => one.role === member.role) * 4 + TIERS.indexOf(member.tier ?? "standard");
  const members = [...board.members].sort((a, b) => order(a) - order(b));
  const chief = members.find((member) => member.role === "chief" && member.backupOf === null) ?? null;
  const counsels = members.filter((member) => member.role === "counsel" && member.backupOf === null);
  const standingLeads = members.filter((member) => member.role === "lead" && member.backupOf === null);
  const [confirmFireCounsel, setConfirmFireCounsel] = useState<string | null>(null);
  const backupOf = (name: string) => board.members.find((member) => member.backupOf === name) ?? null;

  const cards: SlotCard[] = members
    .filter((member) => (member.role === "lead" || takesTasks(member.role)) && member.backupOf === null)
    .map((member) => {
      const role = member.role as SlotRole;
      const backup = backupOf(member.name);
      const fireDisabledReason = role === "lead" ? null : takingFireRefusal(board, member, backup);
      const limit = limitWords(member, nowMs);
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
        ? limit?.onHold && limit.task === activeTask.id
          ? `has ${activeTask.id}`
          : member.held
            ? `busy on ${activeTask.id} (${member.held})`
            : `busy on ${activeTask.id}`
        : member.stopped
          ? "stopped"
          : member.running
            ? "running"
            : limit
              ? "" // Its limit's own lines say what it is and what its slot does next.
              : role === "lead"
                ? "ready on demand"
                : "ready";
      // What a move to its backup would take: its tasks under way, as the board lists them.
      const moves = board.tasks
        .filter((t) => t.assignee === member.name && (t.state === "queued" || t.state === "working" || t.state === "waiting"))
        .map((t) => t.id);
      return {
        name: member.name,
        role,
        tier: hasTier(role) ? member.tier : null,
        runsOn: runsOnLine(member),
        state,
        backup: backup?.name ?? null,
        backupLimit: backup && limitWords(backup, nowMs),
        running: member.running,
        limit,
        retry: retryOf(member),
        // A lead's backup row is its seat's other runs: it is never started by itself.
        backupRetry: role === "lead" ? null : retryOf(backup),
        ...(role === "lead" ? {} : { moves }),
        fireDisabledReason,
        customFire: role === "lead",
      };
    });

  const [open, setOpen] = useState<{
    member: string | null;
    draft: MemberDraft;
    role: MemberRole;
    backupOf?: string;
    slotRole?: SlotRole;
    slotTier?: Tier | null;
    count?: number;
    nameTouched?: boolean;
    initialRuns?: { harness: string; model: string; effort: string };
  } | null>(null);
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  // What was done, in one line; or, for a move or a retry, a line for each outcome as the host gave it.
  const [said, setSaid] = useState<{ where: "leadership" | "slots"; text: string; lines?: MoveWords[] } | null>(null);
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

  const [switching, setSwitching] = useState<string | null>(null);
  const switchingMember = board.members.find((member) => member.name === switching);
  const [firingLead, setFiringLead] = useState<{ name: string; handoverTo: string } | null>(null);

  const openForm = (next: typeof open) => {
    setFiringLead(null);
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
      const editingBackup = board.members.some((member) => member.name === was.member && member.backupOf !== null);
      // An image designer draws with its harness's own image model: its name is never a model
      // name to follow (as "Use model name" is not offered it), only a backup's is.
      const editingTaking = was.member !== null && ((takesTasks(was.role) && was.role !== "designer") || editingBackup);
      const runsChanged =
        draft.harness !== was.draft.harness || draft.model !== was.draft.model || draft.effort !== was.draft.effort;
      const baseRuns = was.initialRuns ?? { harness: was.draft.harness, model: was.draft.model, effort: was.draft.effort };
      if (
        editingTaking &&
        !was.nameTouched &&
        runsChanged &&
        looksModelDerivedName(was.draft.name, baseRuns.harness, baseRuns.model, baseRuns.effort)
      ) {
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
    return member
      ? { harness: member.harness, model: member.modelName ?? member.model ?? "", effort: member.effort ?? "", read: null }
      : null;
  };
  const waits =
    open && !(takesTasks(open.role) && open.draft.role === "designer")
      ? pickWaits(open.draft, models.reads[open.draft.harness], ownOf(open.member))
      : null;

  const isBackup =
    open !== null &&
    (open.backupOf !== undefined || board.members.some((member) => member.name === open.member && member.backupOf !== null));
  const isStandingEdit = open !== null && open.member !== null && outlivesTasks(open.role) && !isBackup;
  const isHiringMultiSlot =
    open !== null && open.member === null && open.backupOf === undefined && open.slotRole !== undefined && slotCap(open.slotRole) > 1;
  const existingInOpenSlot = isHiringMultiSlot && open.slotRole
    ? board.members.filter(
        (member) =>
          member.backupOf === null &&
          member.role === open.slotRole &&
          (!hasTier(open.slotRole) || member.tier === (open.slotTier ?? null)),
      ).length
    : 0;
  const { count: hireCount, most: maxHireCount } =
    isHiringMultiSlot && open.slotRole ? hireCountFor(open.slotRole, open.count, existingInOpenSlot) : { count: 1, most: 1 };
  const hirePreviewNames =
    isHiringMultiSlot && hireCount > 1
      ? expandInstanceNames(open.draft.name, hireCount, board.members.map((member) => member.name))
      : [];

  const confirmFireLead = async () => {
    if (!firingLead) {
      return;
    }
    setBusy(true);
    setRefusal(null);
    setSaid(null);
    const call: Parameters<typeof ask>[2] = firingLead.handoverTo
      ? { call: "memberRemove", name: firingLead.name, handover_to: firingLead.handoverTo }
      : { call: "memberRemove", name: firingLead.name };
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
        where: "slots",
        text: `Removed @${firingLead.name}; open work moved to @${answer.reply.handed_over_to} (${tasks} task${tasks === 1 ? "" : "s"}, ${msgs} message${msgs === 1 ? "" : "s"}).`,
      });
    } else {
      setSaid({ where: "slots", text: `Removed @${firingLead.name}.` });
    }
    teamMutated.current = true;
    setFiringLead(null);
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
      designerHarness(harnesses),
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
              ...(hasOwnHands(open.role) ? { own_hands: spec.ownHands } : {}),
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
    if (effectiveName !== null && was?.backupOf === null && spec.tier !== null && spec.tier !== (was.tier ?? null)) {
      const tier = await ask(bridge, project.slug, { call: "memberTier", name: effectiveName, tier: spec.tier });
      if (!tier.ok) {
        setBusy(false);
        setRefusal(tier.why);
        onChanged();
        return;
      }
      teamMutated.current = true;
    }
    if (effectiveName !== null && hasOwnHands(open.role) && spec.ownHands !== (was?.ownHands ?? false)) {
      const hands = await ask(bridge, project.slug, { call: "memberHands", name: effectiveName, own_hands: spec.ownHands });
      if (!hands.ok) {
        setBusy(false);
        setRefusal(hands.why);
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
          ? `Updated @${now.name}${renameNote} to ${on}; terminal will restart once its turn ends.`
          : `Updated @${now.name}${renameNote} to ${on} from its next start.`,
      });
    } else if (answer.reply.reply === "member") {
      const now = answer.reply.member;
      setSaid({
        where,
        text: now.backupOf
          ? `Added @${now.name} as backup for @${now.backupOf}.`
          : `Hired @${now.name}.`,
      });
    }
    setOpen(null);
    onChanged();
  };

  const actOn = async (
    call: Parameters<typeof ask>[2],
    done: string,
    where: "leadership" | "slots" = "slots",
  ) => {
    setRefusal(null);
    setSaid(null);
    const answer = await ask(bridge, project.slug, call);
    if (!answer.ok) {
      setRefusal(answer.why);
      return;
    }
    if (call.call === "memberRemove" || call.call === "memberToBackup") {
      teamMutated.current = true;
    }
    // A start that failed, or a stop that could not end everything, is never told as done.
    const but = stoppedOrStartedBut(answer.reply);
    if (but && (answer.reply.reply === "memberStarted" || answer.reply.reply === "memberStopped")) {
      setSaid({ where, text: "", lines: [{ tone: "bad", text: `@${answer.reply.member.name} ${but}` }] });
    } else {
      setSaid({ where, text: done });
    }
    onChanged();
  };

  // Try again reports what the host did, from the member as it was when pressed against the
  // member in the reply: what was cleared, apart from what was restarted (a new running terminal,
  // never a running flag alone), apart from a failed start with the host's own task and reason.
  // A refusal changes nothing, and says why.
  const tryAgain = async (name: string, where: "leadership" | "slots") => {
    const before = board.members.find((one) => one.name === name) ?? null;
    setRefusal(null);
    setSaid(null);
    const answer = await ask(bridge, project.slug, { call: "memberStart", name });
    if (!answer.ok) {
      // Shown where it was pressed, in the host's words: nothing was changed.
      setSaid({ where, text: "", lines: [{ tone: "bad", text: answer.why }] });
      return;
    }
    if (answer.reply.reply === "memberStarted") {
      setSaid({ where, text: "", lines: triedAgainWords(before, answer.reply, Date.now()) });
    }
    onChanged();
  };

  const fireFromSlot = (card: SlotCard) => {
    if (card.role === "lead") {
      setOpen(null);
      setRefusal(null);
      setFiringLead({ name: card.name, handoverTo: "" });
      return;
    }
    void actOn({ call: "memberRemove", name: card.name }, `Removed @${card.name}.`, "slots");
  };

  const editFromSlot = (name: string) => {
    const member = board.members.find((one) => one.name === name);
    if (member) {
      const slotRole = member.role as SlotRole;
      openForm({ member: name, draft: draftOf(member), role: member.role, slotRole, slotTier: member.tier });
    }
  };

  const backupFromSlot = (name: string, what: "add" | "change" | "remove") => {
    const member = board.members.find((one) => one.name === name);
    const backup = backupOf(name);
    if (!member) {
      return;
    }
    const slotRole = member.role as SlotRole;
    if (what === "add") {
      openForm({
        member: null,
        draft: { ...emptyDraft(`${name}-backup`.slice(0, 32)), role: slotRole },
        role: member.role,
        backupOf: name,
        slotRole,
        slotTier: member.tier,
      });
    } else if (backup && what === "change") {
      openForm({ member: backup.name, draft: draftOf(backup), role: backup.role, slotRole, slotTier: member.tier });
    } else if (backup) {
      void actOn({ call: "memberRemove", name: backup.name }, `Removed backup @${backup.name}.`, "slots");
    }
  };

  const useBackupFromSlot = async (name: string, now: boolean) => {
    // What is said comes from the host's reply alone. `now` is only what was asked: the host can
    // act at once where "after turn" was asked, and nothing here promises what it did not report.
    setRefusal(null);
    setSaid(null);
    const answer = await ask(bridge, project.slug, { call: "memberToBackup", name, now });
    if (!answer.ok) {
      setRefusal(answer.why);
      return;
    }
    teamMutated.current = true;
    if (answer.reply.reply === "memberSwitched") {
      const { member, moves } = answer.reply;
      // A Lead swaps its seat in place and the host lists no moves: waiting or done, as the member
      // it replied with shows. A worker's tasks under way: one line for each, from the host's own
      // outcome, with the backup it was asked to go to and who has it each from its own field.
      setSaid({ where: "slots", text: "", lines: member.role === "lead" ? [seatSwitchWords(member)] : movesWords(member, moves) });
    }
    onChanged();
  };

  const about =
    open === null
      ? ""
      : open.backupOf !== undefined
        ? `the backup of ${open.backupOf}`
        : (open.member ?? "the new team member");
  const openSlotLabel =
    open !== null && open.slotRole && !isBackup
      ? slotWords(open.slotRole, !hasTier(open.slotRole) || open.draft.tier === "" ? null : (open.draft.tier as Tier))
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
            ? `Backup for @${open.backupOf}`
            : open.member === null
              ? open.role === "chief"
                ? "Hire Chief"
                : open.role === "counsel"
                  ? "Hire Counsel"
                  : `Hire ${openSlotLabel ?? roleName(open.draft.role)}`
              : `Edit @${open.member}`}
        </span>
        {open.member === null && openSlotLabel ? <span className="slot-badge">Slot: {openSlotLabel}</span> : null}
        {open.member !== null && open.slotRole && !isBackup ? (
          <span className="slot-badge">Role: {roleName(open.slotRole)}</span>
        ) : null}
        <button
          type="button"
          className="slot-panel-close"
          aria-label="Close panel"
          title="Close"
          onClick={() => {
            setRefusal(null);
            setOpen(null);
          }}
        >
          ×
        </button>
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
          <InstanceCount
            count={hireCount}
            most={maxHireCount}
            label="Instances to hire"
            onCount={(n) => setOpen((was) => (was ? { ...was, count: n } : null))}
          />
        </>
      ) : !isStandingEdit ? (
        (() => {
          const otherTaken = board.members.filter((member) => member.name !== open.member).map((member) => member.name);
          // An image designer draws with its harness's own image model: no model name to take.
          const modelSuggestion =
            open.role === "designer" && !isBackup
              ? ""
              : suggestedModelName(open.draft.harness, open.draft.model, open.draft.effort, otherTaken, {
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
      {open.member !== null && hasTier(open.role) && !isBackup ? (
        <RoleAndTier draft={open.draft} onChange={setDraft} about={about} tierOnly />
      ) : null}
      <MemberFields
        draft={open.draft}
        harnesses={harnesses}
        models={models}
        onChange={setDraft}
        about={about}
        fresh={open.member === null}
        harnessLocked={isStandingEdit}
        designer={open.role === "designer" && !isBackup}
        key={open.member ?? open.backupOf ?? `${open.role}:${open.slotTier ?? ""}`}
      />
      {hirePreviewNames.length > 1 ? (
        <p className="dialog-note slot-names-preview">Creates: {hirePreviewNames.map((n) => `@${n}`).join(", ")}</p>
      ) : null}
      {isStandingEdit ? (
        <p className="dialog-note">
          Changing model within the same harness restarts the session after the current turn. To change harness, use{" "}
          <button type="button" className="quiet-button" onClick={() => setSwitching(open.member)}>
            Switch
          </button>
        </p>
      ) : null}
      {hasOwnHands(open.role) && !isBackup ? <OwnHands draft={open.draft} onChange={setDraft} about={about} /> : null}
      {open.role === "counsel" ? (
        <p className="dialog-help">Private advisor: inspects board, history, and live terminals; project stays read-only. Drafts to Chief wait for your approval.</p>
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

  const coordStatus = (member: MemberView) => {
    const limit = limitWords(member, nowMs);
    return (
      <>
        <span className="member-meta">{member.running ? "running" : member.stopped ? "stopped" : "not started"}</span>
        {limit ? <LimitLines words={limit} className="member-cooldown" /> : null}
      </>
    );
  };
  // A standing seat's own retry, by its name alone: it has no task.
  const coordRetry = (member: MemberView) => {
    const retry = retryOf(member);
    return retry ? <TryAgain member={member.name} name={retry} onClick={() => void tryAgain(member.name, "leadership")} /> : null;
  };
  const saidAt = (where: "leadership" | "slots") =>
    said?.where !== where ? null : said.lines ? (
      said.lines.map((line) =>
        line.tone === "bad" ? (
          <p key={line.text} className="dialog-refusal" role="alert">
            {line.text}
          </p>
        ) : (
          <p key={line.text} className="dialog-note" role="status" data-tone={line.tone}>
            {line.text}
          </p>
        ),
      )
    ) : (
      <p className="dialog-note" role="status">
        {said.text}
      </p>
    );
  const otherLeads = firingLead ? standingLeads.filter((lead) => lead.name !== firingLead.name) : [];
  const firingBackup = firingLead ? backupOf(firingLead.name) : null;
  const leadFirePanel = firingLead ? (
    <form
      className="staff-add staff-add-lead-fire"
      onSubmit={(event) => {
        event.preventDefault();
        void confirmFireLead();
      }}
    >
      <div className="staff-add-head">
        <span className="staff-add-title">Fire @{firingLead.name}</span>
        <button
          type="button"
          className="slot-panel-close"
          aria-label={`Close fire panel for ${firingLead.name}`}
          title="Close"
          onClick={() => {
            setRefusal(null);
            setFiringLead(null);
          }}
        >
          ×
        </button>
      </div>
      <p className="dialog-help">
        {otherLeads.length > 0
          ? "By default, open features go back to the shared Lead queue (or the backlog), and pending worker tasks and messages go to the Chief. Or hand its open work to another Lead:"
          : "Its open features go back to the shared Lead queue (or the backlog), and pending worker tasks and messages go to the Chief."}
        {firingBackup ? ` Its backup @${firingBackup.name} leaves with it.` : ""}
      </p>
      {otherLeads.length > 0 ? (
        <label>
          Hand over open work to (optional)
          <select
            aria-label={`Hand over work from ${firingLead.name} to`}
            value={firingLead.handoverTo}
            onChange={(event) => setFiringLead({ ...firingLead, handoverTo: event.target.value })}
          >
            <option value="">Return to queue / Chief (default)</option>
            {otherLeads.map((l) => (
              <option key={l.name} value={l.name}>
                @{l.name} (lead)
              </option>
            ))}
          </select>
        </label>
      ) : null}
      {refusal ? (
        <p className="dialog-refusal" role="alert">
          {refusal}
        </p>
      ) : null}
      <div className="staff-add-actions">
        <button type="submit" className="danger-button" disabled={busy} aria-label={`Confirm firing ${firingLead.name}`}>
          Confirm fire
        </button>
        <button
          type="button"
          className="quiet-button"
          onClick={() => {
            setRefusal(null);
            setFiringLead(null);
          }}
        >
          Cancel
        </button>
      </div>
    </form>
  ) : null;

  const slotForms: Partial<Record<SlotRole, { content: React.ReactNode; tier?: Tier | null }>> = {};
  if (open?.slotRole) {
    slotForms[open.slotRole] = { content: form, tier: open.slotTier ?? null };
  } else if (leadFirePanel) {
    slotForms.lead = { content: leadFirePanel, tier: null };
  }

  return (
    <Dialog kind="wide" labelledBy="project-settings-title" onClose={closeAndNotify}>
      <div className="dialog-form">
        <div className="dialog-header">
          <h2 id="project-settings-title">Project settings</h2>
          <p className="dialog-help">
            {project.name} · {project.dir} (right-click the project in the sidebar to rename or describe).
          </p>
        </div>
        <Cooldowns board={board} nowMs={nowMs} />
        <fieldset className="project-section">
          <legend>Leadership</legend>
          <p className="dialog-help">
            One mandatory Chief of Staff and up to {COUNSEL_CAP} optional Counsels (private advisors; project stays read-only; drafts to Chief wait for your approval).
          </p>
          {!chief ? (
            <p className="dialog-refusal" role="alert">
              This project has no Chief yet. Hire a Chief before resuming it.
            </p>
          ) : null}
          <div className="leadership-grid">
            {chief ? (
              <div className="leader-card" data-role="chief" data-member={chief.name}>
                <div className="leader-card-head">
                  <div className="leader-card-title">
                    <span className="member-name">Chief of Staff</span>
                    <span className="leader-badge">required</span>
                  </div>
                </div>
                <span className="member-meta">
                  @{chief.name}
                  {chief.ownHands ? " · own hands" : ""}
                </span>
                <span className="member-meta">{runsOnLine(chief)}</span>
                {coordStatus(chief)}
                <span className="slot-tools">
                  {coordRetry(chief)}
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
                <span className="leader-empty-label">Chief of Staff (required)</span>
                <button
                  type="button"
                  className="primary-button"
                  onClick={() => openForm({ member: null, draft: emptyDraft("chief"), role: "chief" })}
                >
                  Hire Chief
                </button>
              </div>
            )}
            {counsels.map((counsel) => {
              const confirmingThis = confirmFireCounsel === counsel.name;
              return (
                <div key={counsel.name} className="leader-card" data-role="counsel" data-member={counsel.name}>
                  <div className="leader-card-head">
                    <div className="leader-card-title">
                      <span className="member-name">@{counsel.name}</span>
                      <span className="leader-badge">Counsel</span>
                    </div>
                    <button
                      type="button"
                      className="slot-fire"
                      aria-label={`Fire ${counsel.name}`}
                      onClick={() => setConfirmFireCounsel((was) => (was === counsel.name ? null : counsel.name))}
                    >
                      Fire Counsel
                    </button>
                  </div>
                  <span className="member-meta">project read-only · approval-gated drafts to Chief</span>
                  <span className="member-meta">{runsOnLine(counsel)}</span>
                  {coordStatus(counsel)}
                  {confirmingThis ? (
                    <div className="slot-fire-confirm" role="group" aria-label={`Confirm firing ${counsel.name}`}>
                      <span>Fire @{counsel.name}? Pending drafts will be declined.</span>
                      <button
                        type="button"
                        className="danger-button"
                        aria-label={`Confirm fire ${counsel.name}`}
                        onClick={() => {
                          setConfirmFireCounsel(null);
                          void actOn(
                            { call: "memberRemove", name: counsel.name },
                            `Removed @${counsel.name} (Counsel).`,
                            "leadership",
                          );
                        }}
                      >
                        Yes, fire
                      </button>
                      <button type="button" className="quiet-button" onClick={() => setConfirmFireCounsel(null)}>
                        Cancel
                      </button>
                    </div>
                  ) : (
                    <span className="slot-tools">
                      {coordRetry(counsel)}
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
              );
            })}
            {counsels.length < COUNSEL_CAP ? (
              <div className="leader-empty" data-role="counsel">
                <span className="leader-empty-label">Counsel ({counsels.length}/{COUNSEL_CAP})</span>
                <button
                  type="button"
                  className="quiet-button"
                  onClick={() =>
                    openForm({
                      member: null,
                      draft: emptyDraft(nextCounselName(members.map((m) => m.name))),
                      role: "counsel",
                    })
                  }
                >
                  Hire Counsel
                </button>
              </div>
            ) : null}
          </div>
          {open && !open.slotRole ? form : null}
          {saidAt("leadership")}
        </fieldset>
        <fieldset className="project-section">
          <legend>Team slots</legend>
          <p className="dialog-help">
            Each multi-instance slot holds up to {SLOT_INSTANCES_MOST} instances (1 for image designer). Leads are long-lived coordinators (on demand, shared FIFO feature queue) with optional backups; taking roles open one terminal per task.
          </p>
          <SlotGrid
            cards={cards}
            forms={slotForms}
            confirmFire
            onHire={(role, tier) =>
              openForm({
                member: null,
                draft: {
                  ...emptyDraft(nextName(NAME_PREFIX[role], board.members.map((member) => member.name))),
                  role,
                  tier: tier ?? "",
                },
                role,
                slotRole: role,
                slotTier: tier,
                count: 1,
              })
            }
            onFire={fireFromSlot}
            onEdit={editFromSlot}
            onSwitch={(name) => setSwitching(name)}
            onBackup={backupFromSlot}
            onUseBackup={(name, now) => void useBackupFromSlot(name, now)}
            onTryAgain={(name) => void tryAgain(name, "slots")}
          />
          {saidAt("slots")}
          {refusal && !open && !firingLead ? (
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
            setSaid({ where: switchingMember.role === "lead" ? "slots" : "leadership", text: words });
            setOpen(null);
            onChanged();
          }}
          onClose={() => setSwitching(null)}
        />
      ) : null}
    </Dialog>
  );
}
