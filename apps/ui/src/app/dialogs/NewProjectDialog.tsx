import { useEffect, useRef, useState } from "react";
import type { ProjectView } from "../../bindings/ProjectView";
import type { Tier } from "../../bindings/Tier";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import type { HostIdentityInfo } from "../../host/link";
import { pickWaits, useModels } from "../models";
import { Dialog } from "../parts";
import {
  CONTINUE_SESSION_ID_CAPABILITY,
  COUNSEL_CAP,
  expandInstanceNames,
  hireCountFor,
  type MemberDraft,
  NAME_MOST,
  NAME_PREFIX,
  nameFromFolder,
  nextCounselName,
  nextName,
  projectsInFolder,
  projectsNamed,
  sessionIdProblem,
  sessionSpecsOf,
  SLOT_INSTANCES_MOST,
  slotCap,
  type SlotRole,
  specOf,
} from "../projectForms";
import { InstanceCount, type SlotCard, SlotGrid, type SlotOpenForm, slotWords } from "../SlotGrid";
import { harnessName } from "../words";
import { FolderPickerDialog } from "./FolderPickerDialog";
import { emptyDraft, MemberFields, useHarnesses, useResetOnHostChange } from "./MemberFields";

interface KeyedCounsel {
  id: number;
  draft: MemberDraft;
}

interface KeyedSlot {
  id: number;
  draft: MemberDraft;
  count: number;
}

/**
 * New project dialog: folder, name, Leadership (mandatory Chief + up to `COUNSEL_CAP` Counsels), and Team slots
 * (`1×–5×` per role and tier across all six task-taking roles).
 *
 * A folder another project works in is not refused: the new project is a board of its own there,
 * and the form says whose folder it shares.
 */
export function NewProjectDialog({
  bridge,
  existingProjects = [],
  chooseFolder,
  host,
  isRemote,
  hostLabel,
  canContinueSessionId,
  onStarted,
  onClose,
}: {
  bridge: Bridge;
  /** Every project listed: those in the folder typed are named, and this one starts beside them. */
  existingProjects?: readonly ProjectView[] | undefined;
  chooseFolder?: (() => Promise<string | null>) | undefined;
  host?: HostIdentityInfo | undefined;
  isRemote?: boolean | undefined;
  hostLabel?: string | undefined;
  /** Host `"continue-session-id"` capability when already tracked by the parent window. */
  canContinueSessionId?: boolean | undefined;
  onStarted: (project: ProjectView, said: string) => void;
  onClose: () => void;
}) {
  const [browsingRemote, setBrowsingRemote] = useState(false);
  const folderPlaceholder =
    host?.os === "windows"
      ? "C:\\Users\\you\\work\\project"
      : host?.os === "linux"
        ? "/home/you/work/project"
        : "/Users/you/work/project";
  const canBrowseRemote = Boolean(isRemote && host?.capabilities.includes("fs-browse"));
  const canContinueSession =
    canContinueSessionId ?? (host ? host.capabilities.includes(CONTINUE_SESSION_ID_CAPABILITY) : true);
  const { harnesses, problem: harnessProblem } = useHarnesses(bridge);
  const models = useModels(bridge, harnesses);
  const formRef = useRef<HTMLFormElement>(null);
  const nextIdRef = useRef(1);
  const allocId = () => {
    const id = nextIdRef.current;
    nextIdRef.current += 1;
    return id;
  };
  const [dir, setDir] = useState("");
  const [name, setName] = useState("");
  const sameFolderPeers = projectsInFolder(existingProjects, dir);
  const [chief, setChief] = useState<MemberDraft>(emptyDraft("chief"));
  const [counsels, setCounsels] = useState<KeyedCounsel[]>([]);
  const [slots, setSlots] = useState<KeyedSlot[]>([]);
  const [openEditor, setOpenEditor] = useState<number | null>(null);
  const setSlotById = (id: number, change: (was: KeyedSlot) => KeyedSlot) =>
    setSlots((was) => was.map((one) => (one.id === id ? change(one) : one)));
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  const [sessionSubmitCount, setSessionSubmitCount] = useState(0);

  // Reset every seat's Session ID if the target host changes or loses continue-session-id support.
  const clearSessionIds = () => {
    setChief((was) => (was.sessionId ? { ...was, sessionId: "" } : was));
    setCounsels((was) =>
      was.some((one) => Boolean(one.draft.sessionId))
        ? was.map((one) => (one.draft.sessionId ? { ...one, draft: { ...one.draft, sessionId: "" } } : one))
        : was,
    );
    setSessionSubmitCount(0);
  };
  useResetOnHostChange(bridge, host?.hostId, hostLabel, () => {
    clearSessionIds();
    setRefusal(null);
  });
  useEffect(() => {
    if (!canContinueSession) {
      clearSessionIds();
    }
  }, [canContinueSession]);

  const usedNamesSoFar: string[] = [
    chief.name.trim(),
    ...counsels.map(({ draft }) => draft.name.trim()),
  ].filter(Boolean);
  const expandedSlots = slots.map((entry) => {
    const { count } = hireCountFor(entry.draft.role, entry.count, 0);
    const names = expandInstanceNames(entry.draft.name, count, usedNamesSoFar);
    usedNamesSoFar.push(...names);
    return { ...entry, count, names };
  });
  // The form's own words for each group ("worker 1", "worker 2", …); the members' names are generated apart from these.
  const aboutOf = new Map<number, string>();
  expandedSlots.forEach(({ id }, at) => {
    aboutOf.set(id, `worker ${at + 1}`);
  });

  const waits =
    [
      { about: "the Chief", draft: chief },
      ...counsels.map(({ draft }, at) => ({
        about: counsels.length > 1 ? `Counsel ${at + 1}` : "Counsel",
        draft,
      })),
      ...expandedSlots.map(({ id, draft }) => ({ about: aboutOf.get(id) ?? "worker", draft })),
    ]
      .map(({ about, draft }) => {
        const why = pickWaits(draft, models.reads[draft.harness], null);
        return why ? `${about[0]?.toUpperCase()}${about.slice(1)}: ${why}` : null;
      })
      .find((why) => why !== null) ?? null;

  const newCards: SlotCard[] = expandedSlots.flatMap(({ draft, names }) =>
    draft.tier === ""
      ? []
      : names.map((instanceName) => ({
          name: instanceName,
          role: draft.role,
          tier: draft.tier as Tier,
          runsOn: [harnessName(draft.harness, harnesses ?? undefined), draft.model, draft.effort]
            .filter(Boolean)
            .join(" · "),
          state: "ready for tasks",
        })),
  );

  const groupOf = (name: string) => expandedSlots.find((slot) => slot.names.includes(name));
  const fireNew = (card: SlotCard) => {
    const group = groupOf(card.name);
    if (!group) return;
    if (group.count > 1) {
      setSlotById(group.id, (slot) => ({ ...slot, count: slot.count - 1 }));
    } else {
      setSlots((was) => was.filter((slot) => slot.id !== group.id));
      setOpenEditor((cur) => (cur === group.id ? null : cur));
    }
  };

  const newForms: Partial<Record<SlotRole, SlotOpenForm>> = {};
  if (openEditor !== null) {
    const entry = expandedSlots.find((one) => one.id === openEditor);
    if (entry) {
      const { id, draft, count, names } = entry;
      const slotTier = draft.tier !== "" ? (draft.tier as Tier) : null;
      const slot = slotWords(draft.role, slotTier);
      const otherInSlot = expandedSlots
        .filter((w) => w.id !== id && w.draft.role === draft.role && w.draft.tier === draft.tier)
        .reduce((sum, w) => sum + w.count, 0);
      const { most } = hireCountFor(draft.role, count, otherInSlot);
      const aboutLabel = aboutOf.get(id) ?? "worker";
      newForms[draft.role] = {
        tier: slotTier,
        content: (
          <fieldset key={id} className="staff-add">
            <legend>Hire {slot}</legend>
            <div className="staff-add-head">
              <span className="slot-badge">Slot: {slot}</span>
              <button
                type="button"
                className="slot-panel-close"
                aria-label={`Close ${slot} panel`}
                title="Close"
                onClick={() => setOpenEditor(null)}
              >
                ×
              </button>
            </div>
            <label>
              Name
              <input
                aria-label={`Name of ${aboutLabel}`}
                value={draft.name}
                onChange={(event) =>
                  setSlotById(id, (one) => ({ ...one, draft: { ...one.draft, name: event.target.value } }))
                }
                required
                autoComplete="off"
                spellCheck={false}
              />
            </label>
            <InstanceCount
              count={count}
              most={most}
              label={`Instances for ${aboutLabel}`}
              onCount={(n) => setSlotById(id, (one) => ({ ...one, count: n }))}
            />
            <MemberFields
              draft={draft}
              harnesses={harnesses}
              models={models}
              onChange={(now) => setSlotById(id, (one) => ({ ...one, draft: now }))}
              about={aboutLabel}
            />
            {names.length > 1 ? (
              <p className="dialog-note slot-names-preview">Creates: {names.map((n) => `@${n}`).join(", ")}</p>
            ) : null}
            <div className="staff-add-actions">
              <button
                type="button"
                className="quiet-button"
                onClick={() => {
                  setSlots((was) => was.filter((one) => one.id !== id));
                  setOpenEditor((cur) => (cur === id ? null : cur));
                }}
              >
                Remove
              </button>
            </div>
          </fieldset>
        ),
      };
    }
  }

  const start = async () => {
    if (waits) {
      return;
    }
    if (canContinueSession) {
      const invalidSeat = [
        { about: "the Chief", draft: chief },
        ...counsels.map(({ draft }, at) => ({
          about: counsels.length > 1 ? `Counsel ${at + 1}` : "Counsel",
          draft,
        })),
      ].find(({ draft }) => sessionIdProblem(draft.harness, draft.sessionId) !== null);
      if (invalidSeat) {
        setSessionSubmitCount((count) => count + 1);
        setRefusal(null);
        const inputs = formRef.current?.querySelectorAll<HTMLInputElement>("input[data-session-id-for]");
        const invalidInput = inputs
          ? [...inputs].find((el) => el.dataset.sessionIdFor === invalidSeat.about)
          : undefined;
        invalidInput?.focus();
        return;
      }
    }
    setBusy(true);
    setRefusal(null);
    const sessions = canContinueSession
      ? sessionSpecsOf([chief, ...counsels.map(({ draft }) => draft)])
      : [];
    const answer = await ask(bridge, null, {
      call: "projectStart",
      dir: dir.trim(),
      name: name.trim() === "" ? null : name.trim(),
      members: [
        specOf(chief, "chief"),
        ...counsels.map(({ draft }) => specOf(draft, "counsel")),
        ...expandedSlots.flatMap(({ draft, names }) =>
          names.map((memberName) => ({ ...specOf(draft, "taking"), name: memberName })),
        ),
      ],
      ...(sessions.length > 0 ? { sessions } : {}),
    });
    setBusy(false);
    if (!answer.ok) {
      setRefusal(answer.why);
      return;
    }
    if (answer.reply.reply === "projectStarted") {
      const { project, chief_failed, not_started } = answer.reply;
      const failed = [
        ...(chief_failed === null ? [] : [`Chief: ${chief_failed}`]),
        ...not_started.map((one) => `${one.member}: ${one.why}`),
      ];
      onStarted(
        project,
        failed.length === 0 ? `${project.name} started.` : `${project.name} created, but failed to start: ${failed.join("; ")}`,
      );
    }
    onClose();
  };

  return (
    <Dialog kind="wide" labelledBy="new-project-title" onClose={onClose}>
      <form
        ref={formRef}
        className="dialog-form"
        onSubmit={(event) => {
          event.preventDefault();
          void start();
        }}
      >
        <div className="dialog-header">
          <h2 id="new-project-title">New project</h2>
          <p className="dialog-help">Every team member works directly in this folder. ConsensFlow creates no copies or git worktrees.</p>
        </div>
        <div className="project-basics">
          <label>
            Project folder
            <span className="folder-pick">
              <input name="directory" value={dir} onChange={(event) => setDir(event.target.value)} required placeholder={folderPlaceholder} autoComplete="off" spellCheck={false} autoFocus />
              {canBrowseRemote ? (
                <button type="button" className="quiet-button" onClick={() => setBrowsingRemote(true)}>
                  Browse host…
                </button>
              ) : chooseFolder ? (
                <button
                  type="button"
                  className="quiet-button"
                  onClick={() =>
                    void chooseFolder().then((picked) => {
                      if (picked) {
                        setDir(picked);
                      }
                    })
                  }
                >
                  Choose…
                </button>
              ) : null}
            </span>
          </label>
          <label>
            Name
            <input name="name" value={name} onChange={(event) => setName(event.target.value)} maxLength={NAME_MOST} placeholder={nameFromFolder(dir.trim()) || "defaults to folder name"} autoComplete="off" spellCheck={false} />
          </label>
        </div>
        {sameFolderPeers.length > 0 ? (
          <p className="dialog-note shared-folder-note" role="status" data-tone="pending">
            <strong>Shared folder.</strong> {projectsNamed(sameFolderPeers)} already{" "}
            {sameFolderPeers.length === 1 ? "works" : "work"} in this folder. Starting another project here gives it a
            board, slug, team, tasks and history of its own. Files and Git in the folder stay shared on disk by
            design: ConsensFlow makes no copies, clones, merges or worktrees.
          </p>
        ) : null}
        <fieldset className="project-section">
          <legend>Leadership</legend>
          <p className="dialog-help">
            Every project has one Chief of Staff and up to {COUNSEL_CAP} optional Counsels (private advisors; project stays read-only; drafts to Chief wait for your approval).
          </p>
          <div className="leadership-grid leadership-grid-edit">
            <div className="leader-card" data-role="chief">
              <div className="leader-card-head">
                <div className="leader-card-title">
                  <span className="member-name">Chief of Staff</span>
                  <span className="leader-badge">required</span>
                </div>
              </div>
              <div className="leader-fields">
                <MemberFields
                  draft={chief}
                  harnesses={harnesses}
                  models={models}
                  onChange={setChief}
                  about="the Chief"
                  allowSessionId={canContinueSession}
                  sessionSubmitCount={sessionSubmitCount}
                />
              </div>
            </div>
            {counsels.map(({ id, draft: counsel }, at) => {
              const label = counsels.length > 1 ? `Counsel ${at + 1}` : "Counsel";
              return (
                <div key={id} className="leader-card" data-role="counsel">
                  <div className="leader-card-head">
                    <div className="leader-card-title">
                      <span className="member-name">{label}</span>
                      <span className="leader-badge">project read-only</span>
                    </div>
                    <button
                      type="button"
                      className="slot-fire"
                      aria-label={`Remove ${label}`}
                      onClick={() => setCounsels((was) => was.filter((one) => one.id !== id))}
                    >
                      Remove
                    </button>
                  </div>
                  <div className="leader-fields">
                    <label>
                      Name
                      <input
                        aria-label={`Name of ${label}`}
                        value={counsel.name}
                        onChange={(event) =>
                          setCounsels((was) =>
                            was.map((one) => (one.id === id ? { ...one, draft: { ...one.draft, name: event.target.value } } : one)),
                          )
                        }
                        required
                        autoComplete="off"
                        spellCheck={false}
                      />
                    </label>
                    <MemberFields
                      draft={counsel}
                      harnesses={harnesses}
                      models={models}
                      onChange={(now) =>
                        setCounsels((was) => was.map((one) => (one.id === id ? { ...one, draft: now } : one)))
                      }
                      about={label}
                      allowSessionId={canContinueSession}
                      sessionSubmitCount={sessionSubmitCount}
                    />
                    <p className="dialog-help">Private advisor; project stays read-only. Drafts to Chief wait for your approval.</p>
                  </div>
                </div>
              );
            })}
            {counsels.length < COUNSEL_CAP ? (
              <div className="leader-empty" data-role="counsel">
                <span className="leader-empty-label">Counsel ({counsels.length}/{COUNSEL_CAP})</span>
                <button
                  type="button"
                  className="quiet-button"
                  onClick={() => {
                    const suggested = nextCounselName(counsels.map((c) => c.draft.name));
                    setCounsels((was) => [...was, { id: allocId(), draft: emptyDraft(suggested) }]);
                  }}
                >
                  Hire Counsel
                </button>
              </div>
            ) : null}
          </div>
        </fieldset>
        <fieldset className="project-section">
          <legend>Team slots</legend>
          <p className="dialog-help">
            Each slot holds up to {SLOT_INSTANCES_MOST} instances per tier. Each assigned task opens its own terminal.
          </p>
          <SlotGrid
            cards={newCards}
            forms={newForms}
            onHire={(role, tier) => {
              const limit = slotCap(role);
              const countIn = (list: KeyedSlot[]) =>
                list
                  .filter((one) => one.draft.role === role && one.draft.tier === tier)
                  .reduce((sum, one) => sum + one.count, 0);
              if (countIn(slots) >= limit) {
                return;
              }
              const id = allocId();
              setSlots((was) =>
                countIn(was) >= limit
                  ? was
                  : [
                      ...was,
                      {
                        id,
                        draft: {
                          ...emptyDraft(nextName(NAME_PREFIX[role], usedNamesSoFar)),
                          role,
                          tier,
                        },
                        count: 1,
                      },
                    ],
              );
              setOpenEditor(id);
            }}
            onEdit={(memberName) => setOpenEditor(groupOf(memberName)?.id ?? null)}
            onFire={fireNew}
            drafts
          />
        </fieldset>
        {harnessProblem ? (
          <p className="dialog-refusal" role="alert">
            {harnessProblem}
          </p>
        ) : null}
        {refusal ? (
          <p className="dialog-refusal" role="alert">
            {refusal}
          </p>
        ) : null}
        {waits ? (
          <p className="dialog-note model-wait" role="status">
            {waits}
          </p>
        ) : null}
        <div className="dialog-actions">
          <button type="button" className="quiet-button" onClick={onClose}>
            Cancel
          </button>
          <button type="submit" className="primary-button" disabled={busy || waits !== null}>
            Start project
          </button>
        </div>
      </form>
      {/* Outside the form: Enter or Go in the picker is the picker's, never Start project (`B2`). */}
      {browsingRemote ? (
        <FolderPickerDialog
          bridge={bridge}
          initialPath={dir}
          hostLabel={hostLabel}
          onPick={(picked) => setDir(picked)}
          onClose={() => setBrowsingRemote(false)}
        />
      ) : null}
    </Dialog>
  );
}
