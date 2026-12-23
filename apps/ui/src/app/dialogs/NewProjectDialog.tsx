import { type Dispatch, type SetStateAction, useCallback, useEffect, useRef, useState } from "react";
import type { ProjectView } from "../../bindings/ProjectView";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import type { HostIdentityInfo } from "../../host/link";
import { draftSlotsFromSpecs, revalidateDraftSlots } from "../defaultTeam";
import { pickWaits, useModels } from "../models";
import { Dialog } from "../parts";
import {
  capitalize,
  CONTINUE_SESSION_ID_CAPABILITY,
  COUNSEL_CAP,
  type MemberDraft,
  NAME_MOST,
  nameFromFolder,
  nextCounselName,
  projectsInFolder,
  projectsNamed,
  sessionIdProblem,
  sessionSpecsOf,
  SLOT_INSTANCES_MOST,
  specOf,
} from "../projectForms";
import { FolderPickerDialog } from "./FolderPickerDialog";
import { emptyDraft, MemberFields, useHarnesses, useResetOnHostChange } from "./MemberFields";
import { type DraftSlot, expandDraftSlots, TeamSlotsEditor } from "./TeamSlotsEditor";

interface KeyedCounsel {
  id: number;
  draft: MemberDraft;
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
  const nextCounselIdRef = useRef(1);
  const [dir, setDir] = useState("");
  const [name, setName] = useState("");
  const sameFolderPeers = projectsInFolder(existingProjects, dir);
  const [chief, setChief] = useState<MemberDraft>(emptyDraft("chief"));
  const [counsels, setCounsels] = useState<KeyedCounsel[]>([]);
  const [slots, setSlots] = useState<DraftSlot[]>([]);
  const slotsRef = useRef(slots);
  slotsRef.current = slots;
  const modelsReadsRef = useRef(models.reads);
  modelsReadsRef.current = models.reads;
  const [prefilledFromDefault, setPrefilledFromDefault] = useState(false);
  const [revalidationNotes, setRevalidationNotes] = useState<string[]>([]);
  const slotsTouchedRef = useRef(false);
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  const [sessionSubmitCount, setSessionSubmitCount] = useState(0);

  const updateSlots = useCallback<Dispatch<SetStateAction<DraftSlot[]>>>((next) => {
    slotsTouchedRef.current = true;
    setSlots(next);
  }, []);

  const leaderNames = [chief.name.trim(), ...counsels.map(({ draft }) => draft.name.trim())].filter(Boolean);
  const leaderNamesRef = useRef(leaderNames);
  leaderNamesRef.current = leaderNames;

  // Prefill team slots from this host's saved Default Team unless the person already edited slots.
  useEffect(() => {
    let alive = true;
    void ask(bridge, null, { call: "defaultTeamGet" }).then((answer) => {
      if (!alive || slotsTouchedRef.current) return;
      if (answer.ok && answer.reply.reply === "defaultTeam" && answer.reply.members && answer.reply.members.length > 0) {
        const prefilled = draftSlotsFromSpecs(answer.reply.members, leaderNamesRef.current);
        const checked = revalidateDraftSlots(prefilled, modelsReadsRef.current);
        const finalSlots = checked ? checked.slots : prefilled;
        slotsRef.current = finalSlots;
        setSlots(finalSlots);
        if (checked && checked.notes.length > 0) {
          setRevalidationNotes(checked.notes);
        }
        setPrefilledFromDefault(true);
      }
    });
    return () => {
      alive = false;
    };
  }, [bridge]);

  // Stamp fresh model-list `read` tokens onto prefilled slots whenever model reads or prefill state arrive.
  useEffect(() => {
    const checked = revalidateDraftSlots(slotsRef.current, models.reads);
    if (!checked) return;
    slotsRef.current = checked.slots;
    setSlots(checked.slots);
    if (checked.notes.length > 0) {
      setRevalidationNotes((was) => [...new Set([...was, ...checked.notes])]);
    }
  }, [models.reads, prefilledFromDefault]);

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

  const expandedSlots = expandDraftSlots(slots, leaderNames);

  const waits =
    [
      { about: "the Chief", draft: chief },
      ...counsels.map(({ draft }, at) => ({
        about: counsels.length > 1 ? `Counsel ${at + 1}` : "Counsel",
        draft,
      })),
      ...expandedSlots.map(({ about, draft }) => ({ about, draft })),
    ]
      .map(({ about, draft }) => {
        const why = pickWaits(draft, models.reads[draft.harness], null);
        return why ? `${capitalize(about)}: ${why}` : null;
      })
      .find((why) => why !== null) ?? null;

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
                    const id = nextCounselIdRef.current;
                    nextCounselIdRef.current += 1;
                    const suggested = nextCounselName(counsels.map((c) => c.draft.name));
                    setCounsels((was) => [...was, { id, draft: emptyDraft(suggested) }]);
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
            {prefilledFromDefault
              ? ` Prefilled from ${hostLabel ? `${hostLabel}'s` : "this host's"} default team — edit any slot below.`
              : ""}
          </p>
          <TeamSlotsEditor
            mode="draft"
            slots={slots}
            onSlotsChange={updateSlots}
            reservedNames={leaderNames}
            harnesses={harnesses}
            models={models}
          />
          {revalidationNotes.length > 0 ? (
            <p className="dialog-note" role="status" data-tone="pending">
              {revalidationNotes.join(" ")}
            </p>
          ) : null}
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
