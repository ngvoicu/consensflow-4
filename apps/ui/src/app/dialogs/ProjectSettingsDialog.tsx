import { useEffect, useRef, useState } from "react";
import type { BoardCall } from "../../bindings/BoardCall";
import type { BoardView } from "../../bindings/BoardView";
import type { MemberRole } from "../../bindings/MemberRole";
import type { MemberView } from "../../bindings/MemberView";
import type { ProjectView } from "../../bindings/ProjectView";
import type { TaskView } from "../../bindings/TaskView";
import type { Tier } from "../../bindings/Tier";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { type Own, pickWaits, useModels } from "../models";
import { Dialog } from "../parts";
import {
  COUNSEL_CAP,
  designerHarness,
  draftOf,
  expandInstanceNames,
  hasTier,
  hiredAs,
  hireCountFor,
  looksModelDerivedName,
  type MemberDraft,
  NAME_PREFIX,
  nextCounselName,
  nextName,
  outlivesTasks,
  projectsInFolder,
  projectsNamed,
  roleName,
  SLOT_INSTANCES_MOST,
  SLOT_ROLES,
  slotCap,
  type SlotRole,
  slotRoleOf,
  specOf,
  suggestedModelName,
  takesTasks,
  TIERS,
} from "../projectForms";
import { InstanceCount, type SlotCard, SlotGrid, slotWords } from "../SlotGrid";
import { recoveryStatus, harnessName, type MoveWords, restartPending, stoppedOrStartedBut, tryAgainWords } from "../words";
import { emptyDraft, MemberFields, RoleAndTier, useHarnesses } from "./MemberFields";
import { canSwitchMember, SwitchDialog } from "./SwitchDialog";

const runsOnLine = (member: MemberView) => {
  const model = member.modelName ?? member.model;
  const pendingTo = member.pendingSwitch?.to || member.switchingTo;
  const waitingOn = member.pendingSwitch?.waitingOn;
  return [
    harnessName(member.harness),
    model ? ` · ${model}` : " · default model",
    member.effort ? ` · ${member.effort}` : "",
    member.args.length > 0 ? ` · args: ${member.args.join(" ")}` : "",
    pendingTo ? ` · switching to ${pendingTo} after turn${waitingOn ? ` (${waitingOn})` : ""}` : "",
  ].join("");
};

/** The host also checks work outside the current view, including unanswered questions. */
function fireRefusal(board: BoardView, member: MemberView): string | null {
  const active = (task: TaskView) =>
    task.state !== "backlog" && task.state !== "finished" && task.state !== "checked" && task.state !== "cancelled";
  const own = board.tasks.filter((task) => task.assignee === member.name);
  const held = own.find(active);
  if (member.role !== "lead") {
    return held ? `${member.name} still holds ${held.id}: accept or cancel it before firing` : null;
  }
  if (held) return `${member.name} holds ${held.id} still: a Lead is fired once it holds no active or queued work`;
  const features = new Set(own.map((task) => task.id));
  const delegated = board.tasks.find((task) =>
    task.parentFeatureId !== undefined && features.has(task.parentFeatureId) && active(task),
  );
  return delegated ? `${member.name} owns ${delegated.id} still: a Lead is fired once its delegated tasks are finished or cancelled` : null;
}

function teamStatus(member: MemberView, tasks: TaskView[]): string {
  const status = member.availability;
  const recovery = recoveryStatus(status, Date.now());
  if (recovery) return recovery;
  if (status.state === "paused" || status.state === "stopped") return status.state;
  if (member.limit?.kind === "rate") {
    return ["Rate limited", member.limit.task].filter(Boolean).join(" · ");
  }
  const task = tasks.find((t) => t.assignee === member.name &&
    (t.state === "working" || t.state === "queued" || t.state === "waiting" || t.state === "done"));
  if (task) return `busy on ${task.id}${member.held ? ` (${member.held})` : ""}`;
  if (member.running) return "running";
  if (member.off === "starting") return "starting";
  if (member.role === "lead") return "ready on demand";
  return takesTasks(member.role) ? "ready" : "not started";
}

/**
 * Project settings dialog: Leadership (mandatory Chief + up to `COUNSEL_CAP` Counsels) and Team slots
 * (`1×–5×` tier-less Leads first, then task-taking roles).
 */
export function ProjectSettingsDialog({
  bridge,
  board,
  initialMember,
  projects = [],
  onChanged,
  onRemove,
  onRenamed,
  onClose,
}: {
  bridge: Bridge;
  board: BoardView;
  initialMember?: string | undefined;
  /** Every project listed: those in this one's folder are named. */
  projects?: readonly ProjectView[] | undefined;
  onChanged: () => void;
  onRemove?: (() => void) | undefined;
  onRenamed?: ((from: string, to: string) => void) | undefined;
  onClose: () => void;
}) {
  const { harnesses, problem: harnessProblem } = useHarnesses(bridge);
  const models = useModels(bridge, harnesses);
  const project = board.project;
  const sameFolderPeers = projectsInFolder(projects, project.dir, project.slug);
  const order = (member: MemberView) =>
    member.role === "chief"
      ? 0
      : member.role === "counsel"
        ? 1
        : 2 + SLOT_ROLES.findIndex((one) => one.role === slotRoleOf(member.role)) * 4 + TIERS.indexOf(member.tier ?? "standard");
  const members = [...board.members].sort((a, b) => order(a) - order(b));
  const chief = members.find((member) => member.role === "chief") ?? null;
  const counsels = members.filter((member) => member.role === "counsel");
  const [confirmFireCounsel, setConfirmFireCounsel] = useState<string | null>(null);

  const membersIn = (role: SlotRole, tier: Tier | null) =>
    members.filter((member) => slotRoleOf(member.role) === role && (!hasTier(role) || member.tier === tier));

  const slotEditor = (name: string) => {
    const member = members.find((one) => one.name === name);
    const slotRole = member && slotRoleOf(member.role);
    if (!member || !slotRole) return null;
    const draft = draftOf(member);
    return {
      member: name, draft, role: slotRole, slotRole, slotTier: member.tier,
      initialRuns: { harness: draft.harness, model: draft.model, effort: draft.effort },
    };
  };

  const [open, setOpen] = useState<{
    member: string | null;
    draft: MemberDraft;
    role: MemberRole;
    slotRole?: SlotRole;
    slotTier?: Tier | null;
    count?: number;
    nameTouched?: boolean;
    initialRuns?: { harness: string; model: string; effort: string };
  } | null>(() => initialMember ? slotEditor(initialMember) : null);
  const editorForm = useRef<HTMLFormElement>(null);
  useEffect(() => {
    if (open?.member) editorForm.current?.scrollIntoView?.({ block: "nearest" });
  }, [open?.member]);
  const [busy, setBusy] = useState(false);
  const [recoveryProblem, setRecoveryProblem] = useState("");
  const changeRecovery = async (enabled: boolean) => {
    setBusy(true);
    setRecoveryProblem("");
    try {
      const result = await ask(bridge, project.slug, { call: "projectAutoQuotaRecovery", enabled });
      if (result.ok) onChanged();
      else setRecoveryProblem(result.why);
    } finally {
      setBusy(false);
    }
  };
  const [refusal, setRefusal] = useState<string | null>(null);
  // A refusal in Team slots lands below the whole grid, far from the card that was pressed, and
  // nothing else changes: it is brought into view. (A plain test page has nothing to scroll.)
  const slotsRefusal = useRef<HTMLParagraphElement>(null);
  useEffect(() => {
    slotsRefusal.current?.scrollIntoView?.({ block: "center" });
  }, [refusal]);
  const [said, setSaid] = useState<{ where: "leadership" | "slots"; text: string; tone?: MoveWords["tone"] } | null>(null);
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

  const [pendingRetry, setPendingRetry] = useState<string | null>(null);
  const retryFor = (member: MemberView, where: "leadership" | "slots") => {
    if (project.paused || member.stopped || member.off === "starting" || restartPending(member)) return null;
    const { availability, name } = member;
    let call: Extract<BoardCall, { call: "memberRetry" | "memberStart" }>;
    if (availability.state === "blocked" && !availability.retrying && availability.actions?.includes("tryAgain")) {
      call = { call: "memberRetry", name, key: availability.key };
    } else if (availability.state === "resting" || (availability.state === "available" && member.limit?.kind === "rate" && member.limit.task)) {
      call = { call: "memberStart", name };
    } else {
      return null;
    }
    const retry = async () => {
      setPendingRetry(name);
      setRefusal(null);
      setSaid(null);
      try {
        const answer = await ask(bridge, project.slug, call);
        if (!answer.ok) {
          setSaid({ where, text: answer.why, tone: "bad" });
        } else {
          const failure = stoppedOrStartedBut(answer.reply);
          setSaid(failure
            ? { where, text: `@${name} ${failure}`, tone: "bad" }
            : { where, text: `Retry requested for @${name}.` });
        }
        onChanged();
      } finally {
        setPendingRetry(null);
      }
    };
    return (
      <button
        type="button"
        className="quiet-button"
        aria-label={tryAgainWords(name)}
        disabled={pendingRetry !== null}
        onClick={() => void retry()}
      >
        {pendingRetry === name ? "Requesting…" : "Try again"}
      </button>
    );
  };

  const cards: SlotCard[] = members.flatMap((member) => {
    const role = slotRoleOf(member.role);
    if (role === null) return [];
    return {
      name: member.name,
      role,
      tier: hasTier(role) ? member.tier : null,
      runsOn: runsOnLine(member),
      state: teamStatus(member, board.tasks),
      hiredAs: hiredAs(member),
      fireDisabledReason: fireRefusal(board, member),
      canSwitch: role === "lead" && canSwitchMember(member),
      retry: retryFor(member, "slots"),
    };
  });

  const [switching, setSwitching] = useState<string | null>(null);
  const switchingMember = board.members.find((member) => member.name === switching);

  const openForm = (next: typeof open) => {
    setRefusal(null);
    setSaid(null);
    setOpen(next);
  };

  const setDraft = (draft: MemberDraft) =>
    setOpen((was) => {
      if (!was) {
        return null;
      }
      const editingTaking = was.member !== null && takesTasks(was.role) && was.role !== "designer";
      const runsChanged =
        draft.harness !== was.draft.harness || draft.model !== was.draft.model || draft.effort !== was.draft.effort;
      const baseRuns = was.initialRuns ?? was.draft;
      if (
        editingTaking &&
        !was.nameTouched &&
        runsChanged &&
        looksModelDerivedName(was.draft.name, baseRuns.harness, baseRuns.model, baseRuns.effort)
      ) {
        const otherTaken = board.members.filter((member) => member.name !== was.member).map((member) => member.name);
        const autoName = suggestedModelName(draft.harness, draft.model, draft.effort, otherTaken);
        if (autoName) {
          return { ...was, draft: { ...draft, name: autoName } };
        }
      }
      return { ...was, draft };
    });

  const edited = board.members.find((member) => member.name === open?.member);
  const own: Own = edited
    ? { harness: edited.harness, model: edited.modelName ?? edited.model ?? "", effort: edited.effort ?? "", read: null }
    : null;
  const isStandingEdit = open !== null && open.member !== null && outlivesTasks(open.role);
  const hiring = open?.member === null ? open.slotRole : undefined;
  const existingInOpenSlot = hiring ? membersIn(hiring, open?.slotTier ?? null).length : 0;
  const isHiringMultiSlot = hiring !== undefined && slotCap(hiring) > 1;
  const waits = hiring && existingInOpenSlot >= slotCap(hiring)
    ? "This slot is full. Close the form and choose another slot."
    : open && open.draft.role !== "designer"
      ? pickWaits(open.draft, models.reads[open.draft.harness], own)
      : null;

  // Keep the current tier available even if a converted slot exceeds its hiring limit.
  const editedRole = edited && slotRoleOf(edited.role);
  const fullTiers =
    edited && editedRole && hasTier(editedRole)
      ? TIERS.filter((tier) => tier !== edited.tier && membersIn(editedRole, tier).length >= slotCap(editedRole))
      : [];
  const { count: hireCount, most: maxHireCount } =
    isHiringMultiSlot ? hireCountFor(hiring, open?.count, existingInOpenSlot) : { count: 1, most: 1 };
  const hirePreviewNames =
    open && isHiringMultiSlot && hireCount > 1
      ? expandInstanceNames(open.draft.name, hireCount, board.members.map((member) => member.name))
      : [];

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
    if (open.member === null && hireCount > 1) {
      const hired: string[] = [];
      for (const targetName of hirePreviewNames) {
        const step = await ask(bridge, project.slug, { call: "memberAdd", ...spec, name: targetName });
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
      open.member === null
        ? await ask(bridge, project.slug, { call: "memberAdd", ...spec })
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
    const was = edited;
    const effectiveName =
      open.member !== null && answer.reply.reply === "memberChanged" ? answer.reply.member.name : open.member;
    const renamedFrom = open.member !== null && effectiveName !== null && effectiveName !== open.member ? open.member : null;
    if (renamedFrom !== null && effectiveName !== null) {
      onRenamed?.(renamedFrom, effectiveName);
      teamMutated.current = true;
    }
    if (
      open.member === null ||
      (was !== undefined &&
        (was.harness !== spec.harness ||
          (was.modelName ?? was.model ?? null) !== spec.model ||
          (was.effort ?? null) !== spec.effort))
    ) {
      teamMutated.current = true;
    }
    if (effectiveName !== null && was !== undefined && spec.tier !== null && spec.tier !== (was.tier ?? null)) {
      const tier = await ask(bridge, project.slug, { call: "memberTier", name: effectiveName, tier: spec.tier });
      if (!tier.ok) {
        setBusy(false);
        setRefusal(tier.why);
        onChanged();
        return;
      }
      teamMutated.current = true;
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
        text: `Hired @${now.name}.`,
      });
    }
    setOpen(null);
    onChanged();
  };

  const removeMember = async (name: string, where: "leadership" | "slots") => {
    setRefusal(null);
    setSaid(null);
    const answer = await ask(bridge, project.slug, { call: "memberRemove", name });
    if (!answer.ok) {
      setRefusal(answer.why);
      return;
    }
    teamMutated.current = true;
    setSaid({ where, text: `Removed @${name}${where === "leadership" ? " (Counsel)" : ""}.` });
    onChanged();
  };

  const editFromSlot = (name: string) => openForm(slotEditor(name));

  const about = open?.member ?? "the new team member";
  const openSlotLabel =
    open !== null && open.slotRole
      ? slotWords(open.slotRole, !hasTier(open.slotRole) || open.draft.tier === "" ? null : (open.draft.tier as Tier))
      : null;

  const form = open ? (
    <form
      ref={editorForm}
      className="staff-add"
      onSubmit={(event) => {
        event.preventDefault();
        void save();
      }}
    >
      <div className="staff-add-head">
        <span className="staff-add-title">
          {open.member === null
            ? open.role === "counsel" ? "Hire Counsel" : `Hire ${openSlotLabel ?? roleName(open.draft.role)}`
            : `Edit @${open.member}`}
        </span>
        {open.member === null && openSlotLabel ? <span className="slot-badge">Slot: {openSlotLabel}</span> : null}
        {open.member !== null && open.slotRole ? (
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
              aria-label="Name of the team member"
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
            open.role === "designer" ? "" : suggestedModelName(open.draft.harness, open.draft.model, open.draft.effort, otherTaken);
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
      {open.member !== null && hasTier(open.role) ? (
        <RoleAndTier draft={open.draft} onChange={setDraft} about={about} tierOnly fullTiers={fullTiers} />
      ) : null}
      <MemberFields
        draft={open.draft}
        harnesses={harnesses}
        models={models}
        onChange={setDraft}
        about={about}
        fresh={open.member === null}
        harnessLocked={isStandingEdit}
        onSwitch={isStandingEdit && edited && canSwitchMember(edited) ? () => setSwitching(edited.name) : undefined}
        designer={open.role === "designer"}
        key={open.member ?? `${open.role}:${open.slotTier ?? ""}`}
      />
      {hirePreviewNames.length > 1 ? (
        <p className="dialog-note slot-names-preview">Creates: {hirePreviewNames.map((n) => `@${n}`).join(", ")}</p>
      ) : null}
      {edited?.availability.state === "blocked" && !isStandingEdit ? (
        <p className="dialog-note">Changing the harness or model keeps @{edited.name} blocked until recovery is confirmed.</p>
      ) : null}
      {isStandingEdit && (
        <p className="dialog-note">Changing the model restarts the session after the current turn.</p>
      )}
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

  const coordStatus = (member: MemberView) => <span className="member-meta">{teamStatus(member, board.tasks)}</span>;
  const saidAt = (where: "leadership" | "slots") =>
    said?.where !== where ? null : said.tone === "bad" ? (
      <p className="dialog-refusal" role="alert">{said.text}</p>
    ) : (
      <p className="dialog-note" role="status" data-tone={said.tone}>{said.text}</p>
    );

  const slotForms: Partial<Record<SlotRole, { content: React.ReactNode; tier?: Tier | null }>> = {};
  if (open?.slotRole) {
    slotForms[open.slotRole] = { content: form, tier: open.slotTier ?? null };
  }

  return (
    <Dialog kind="wide" labelledBy="project-settings-title" onClose={closeAndNotify}>
      <div className="dialog-form">
        <div className="dialog-header">
          <h2 id="project-settings-title">Project settings</h2>
          <p className="dialog-help">
            {project.name} · {project.dir} (right-click the project in the sidebar to rename or describe).
          </p>
          {sameFolderPeers.length > 0 ? (
            <p className="dialog-help shared-folder-note" role="note">
              <strong>Shared folder.</strong> {projectsNamed(sameFolderPeers)} {sameFolderPeers.length === 1 ? "works" : "work"}{" "}
              in this folder too: files and Git are shared by design, and each project keeps its own board, team and
              history.
            </p>
          ) : null}
        </div>
        <label className="choice-row">
          <input type="checkbox" checked={project.autoQuotaRecovery ?? true} disabled={busy}
            onChange={(event) => void changeRecovery(event.currentTarget.checked)} />
          <strong>Automatic quota recovery</strong>
          <span className="dialog-help">
            Retry once at a confirmed reset. Unstarted work may move to a lower tier if quota blocks the entire tier.
          </span>
        </label>
        {recoveryProblem && <p className="dialog-refusal" role="alert">{recoveryProblem}</p>}
        <fieldset className="project-section">
          <legend>Leadership</legend>
          <p className="dialog-help">
            One mandatory Chief of Staff and up to {COUNSEL_CAP} optional Counsels (private advisors; project stays read-only; drafts to Chief wait for your approval).
          </p>
          <div className="leadership-grid">
            {chief ? (
              <div className="leader-card" data-role="chief" data-member={chief.name}>
                <div className="leader-card-head">
                  <div className="leader-card-title">
                    <span className="member-name">Chief of Staff</span>
                    <span className="leader-badge">required</span>
                  </div>
                </div>
                <span className="member-meta">@{chief.name}</span>
                <span className="member-meta">{runsOnLine(chief)}</span>
                {coordStatus(chief)}
                <span className="slot-tools">
                  {retryFor(chief, "leadership")}
                  <button
                    type="button"
                    className="quiet-button"
                    aria-label={`Edit ${chief.name}`}
                    onClick={() => openForm({ member: chief.name, draft: draftOf(chief), role: chief.role })}
                  >
                    Edit
                  </button>
                  {canSwitchMember(chief) ? (
                    <button type="button" className="primary-button" aria-label={`Switch ${chief.name}`} onClick={() => setSwitching(chief.name)}>
                      Switch harness
                    </button>
                  ) : null}
                </span>
              </div>
            ) : null}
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
                          void removeMember(counsel.name, "leadership");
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
                      {retryFor(counsel, "leadership")}
                      <button
                        type="button"
                        className="quiet-button"
                        aria-label={`Edit ${counsel.name}`}
                        onClick={() => openForm({ member: counsel.name, draft: draftOf(counsel), role: counsel.role })}
                      >
                        Edit
                      </button>
                      {canSwitchMember(counsel) ? (
                        <button type="button" className="primary-button" aria-label={`Switch ${counsel.name}`} onClick={() => setSwitching(counsel.name)}>
                          Switch harness
                        </button>
                      ) : null}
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
            Each multi-instance slot holds up to {SLOT_INSTANCES_MOST} instances (1 for image designer). Leads start on demand and share one feature queue. Each assigned task opens its own terminal.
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
            onFire={(card) => void removeMember(card.name, "slots")}
            onEdit={editFromSlot}
            onSwitch={(name) => setSwitching(name)}
          />
          {saidAt("slots")}
          {refusal && !open ? (
            <p ref={slotsRefusal} className="dialog-refusal" role="alert">
              {refusal}
            </p>
          ) : null}
          {harnessProblem ? (
            <p className="dialog-refusal" role="alert">
              {harnessProblem}
            </p>
          ) : null}
        </fieldset>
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
          onSaid={(words, tone) => {
            setSaid({
              where: switchingMember.role === "lead" ? "slots" : "leadership",
              text: words,
              tone: tone ?? "ok",
            });
            setOpen(null);
            onChanged();
          }}
          onClose={() => setSwitching(null)}
        />
      ) : null}
    </Dialog>
  );
}
