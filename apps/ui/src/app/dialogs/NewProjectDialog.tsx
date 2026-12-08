import { Fragment, useRef, useState } from "react";
import type { ProjectView } from "../../bindings/ProjectView";
import type { SpecsOverride } from "../../bindings/SpecsOverride";
import type { Tier } from "../../bindings/Tier";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import type { HostIdentityInfo } from "../../host/link";
import { pickWaits, useModels } from "../models";
import { Dialog } from "../parts";
import { DESIGNER_HARNESS, expandInstanceNames, LEADS_MOST, NAME_MOST, NAME_PREFIX, nameFromFolder, type MemberDraft, SLOT_INSTANCES_MOST, specOf, TAKING_ROLES, type TakingRole } from "../projectForms";
import { type SlotCard, SlotGrid, type SlotOpenForm, slotWords } from "../SlotGrid";
import { harnessName } from "../words";
import { FolderPickerDialog } from "./FolderPickerDialog";
import { emptyDraft, MemberFields, nextName, OwnHands, useHarnesses } from "./MemberFields";
import { SpecsSection } from "./SpecsSection";

interface KeyedLead {
  id: number;
  draft: MemberDraft;
}

interface KeyedWorker {
  id: number;
  draft: MemberDraft;
  count: number;
  backup: MemberDraft | null;
}

/**
 * A new project: its folder, its name, Leadership (the Chief and up to three leads) at the top,
 * and the team's role × tier slots below. The Chief's and the leads' terminals are started with
 * the project, for the person to brief them there.
 */
export function NewProjectDialog({
  bridge,
  chooseFolder,
  host,
  isRemote,
  hostLabel,
  onStarted,
  onClose,
}: {
  bridge: Bridge;
  /** Asks the person for a folder with the system's own dialog; bypassed when connected to a remote host. */
  chooseFolder?: (() => Promise<string | null>) | undefined;
  /** Connected host metadata (OS/home/path separator) for OS-appropriate folder placeholders (`RM-07`). */
  host?: HostIdentityInfo | undefined;
  isRemote?: boolean | undefined;
  hostLabel?: string | undefined;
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
  const { harnesses, problem: harnessProblem } = useHarnesses(bridge);
  const models = useModels(bridge, harnesses);
  const nextIdRef = useRef(1);
  const allocId = () => {
    const id = nextIdRef.current;
    nextIdRef.current += 1;
    return id;
  };
  const [dir, setDir] = useState("");
  const [name, setName] = useState("");
  const [specsOverride, setSpecsOverride] = useState<SpecsOverride | undefined>(undefined);
  const [hasChief, setHasChief] = useState(true);
  const [chief, setChief] = useState<MemberDraft>(emptyDraft("chief"));
  const [hasCounsel, setHasCounsel] = useState(false);
  const [counsel, setCounsel] = useState<MemberDraft>(emptyDraft("counsel"));
  // Stable client IDs prevent React index-key state corruption when items are removed (`ARCH-27`).
  const [leads, setLeads] = useState<KeyedLead[]>([]);
  // Each member that takes tasks, with its optional backup.
  const [workers, setWorkers] = useState<KeyedWorker[]>([]);
  const setWorkerById = (id: number, change: (was: KeyedWorker) => KeyedWorker) =>
    setWorkers((was) => was.map((one) => (one.id === id ? change(one) : one)));
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  // Somebody to brief: the Chief, or a lead.
  const nobody = !hasChief && leads.length === 0;
  // Every member waits for a model picked from a usable list of its harness's.
  const waits =
    [
      ...(hasChief ? [{ about: "the Chief", draft: chief }] : []),
      ...leads.map(({ draft }, at) => ({ about: `lead ${at + 1}`, draft })),
      ...workers.flatMap(({ draft, backup }, at) => [
        ...(draft.role === "designer" ? [] : [{ about: `worker ${at + 1}`, draft }]),
        ...(backup ? [{ about: `the backup of ${draft.name}`, draft: backup }] : []),
      ]),
    ]
      .map(({ about, draft }) => {
        const why = pickWaits(draft, models.reads[draft.harness], null);
        return why ? `${about[0]?.toUpperCase()}${about.slice(1)}: ${why}` : null;
      })
      .find((why) => why !== null) ?? null;

  const usedNamesSoFar: string[] = [
    ...(hasChief ? [chief.name.trim()] : []),
    ...leads.map(({ draft }) => draft.name.trim()),
    ...(hasCounsel ? [counsel.name.trim()] : []),
  ].filter(Boolean);
  const expandedWorkers = workers.map((entry) => {
    const count = entry.draft.role === "designer" ? 1 : Math.max(1, Math.min(SLOT_INSTANCES_MOST, entry.count));
    const names = expandInstanceNames(entry.draft.name, count, usedNamesSoFar);
    usedNamesSoFar.push(...names);
    if (entry.backup?.name.trim()) {
      usedNamesSoFar.push(entry.backup.name.trim());
    }
    return { ...entry, count, names };
  });

  const newCards: SlotCard[] = expandedWorkers.flatMap(({ draft, backup, names }) =>
    draft.role !== "designer" && draft.tier === ""
      ? []
      : names.map((instanceName, idx) => ({
          name: instanceName,
          role: draft.role,
          tier: draft.role === "designer" ? null : (draft.tier as Tier),
          own: idx === 0,
          runsOn: [harnessName(draft.role === "designer" ? DESIGNER_HARNESS : draft.harness), draft.role === "designer" ? null : draft.model, draft.role === "designer" ? null : draft.effort]
            .filter(Boolean)
            .join(" · "),
          state: "starts with the project",
          backup: idx === 0 ? (backup?.name ?? null) : null,
        })),
  );
  const fireNew = (card: SlotCard) => {
    const match = expandedWorkers.find((entry) => entry.names.includes(card.name));
    if (!match) {
      return;
    }
    setWorkers((was) =>
      match.count > 1
        ? was.map((one) => (one.id === match.id ? { ...one, count: Math.max(1, one.count - 1) } : one))
        : was.filter((one) => one.id !== match.id),
    );
  };

  const newForms: Partial<Record<TakingRole, SlotOpenForm>> = {};
  for (const { role } of TAKING_ROLES) {
    const here = expandedWorkers.flatMap((worker, at) => (worker.draft.role === role ? [{ ...worker, at }] : []));
    if (here.length === 0) {
      continue;
    }
    const last = here[here.length - 1];
    newForms[role] = {
      tier: last && last.draft.role !== "designer" && last.draft.tier !== "" ? (last.draft.tier as Tier) : null,
      content: here.map(({ id, draft, backup, count, names, at }) => {
        const slot = slotWords(draft.role, draft.role === "designer" || draft.tier === "" ? null : (draft.tier as Tier));
        const otherInSlot =
          draft.role === "designer"
            ? 0
            : expandedWorkers
                .filter((w) => w.id !== id && w.draft.role === draft.role && w.draft.tier === draft.tier)
                .reduce((sum, w) => sum + w.count, 0);
        const maxCount = draft.role === "designer" ? 1 : Math.max(1, SLOT_INSTANCES_MOST - otherInSlot);
        return (
          <Fragment key={id}>
            <fieldset className="staff-add">
              <legend>Hire {slot}</legend>
              <div className="staff-add-head">
                <span className="slot-badge">Slot: {slot}</span>
              </div>
              <label>
                Name
                <input
                  aria-label={`Name of worker ${at + 1}`}
                  value={draft.name}
                  onChange={(event) => setWorkerById(id, (one) => ({ ...one, draft: { ...one.draft, name: event.target.value } }))}
                  required
                  autoComplete="off"
                  spellCheck={false}
                />
              </label>
              {draft.role !== "designer" && maxCount > 1 ? (
                <div className="slot-count-field">
                  <span>Instances</span>
                  <div className="slot-count-picker" role="group" aria-label={`Instances for worker ${at + 1}`}>
                    {Array.from({ length: maxCount }, (_, idx) => idx + 1).map((n) => (
                      <button
                        key={n}
                        type="button"
                        className="slot-count-btn"
                        aria-pressed={count === n}
                        onClick={() => setWorkerById(id, (one) => ({ ...one, count: n }))}
                      >
                        {n}×
                      </button>
                    ))}
                  </div>
                </div>
              ) : null}
              <MemberFields
                draft={draft}
                harnesses={harnesses}
                models={models}
                onChange={(now) => setWorkerById(id, (one) => ({ ...one, draft: now }))}
                about={`worker ${at + 1}`}
                designer={draft.role === "designer"}
              />
              {names.length > 1 ? <p className="dialog-note slot-names-preview">Creates: {names.map((n) => `@${n}`).join(", ")}</p> : null}
              <div className="staff-add-actions">
                <button type="button" className="quiet-button" onClick={() => setWorkers((was) => was.filter((one) => one.id !== id))}>
                  Fire
                </button>
              </div>
            </fieldset>
            {backup ? (
              <fieldset className="staff-add">
                <legend>The backup of {draft.name}</legend>
                <label>
                  Name
                  <input
                    aria-label={`Name of the backup of ${draft.name}`}
                    value={backup.name}
                    onChange={(event) => setWorkerById(id, (one) => ({ ...one, backup: one.backup && { ...one.backup, name: event.target.value } }))}
                    required
                    autoComplete="off"
                    spellCheck={false}
                  />
                </label>
                <MemberFields
                  draft={backup}
                  harnesses={harnesses}
                  models={models}
                  onChange={(now) => setWorkerById(id, (one) => ({ ...one, backup: now }))}
                  about={`the backup of ${draft.name}`}
                />
                <div className="staff-add-actions">
                  <button type="button" className="quiet-button" onClick={() => setWorkerById(id, (one) => ({ ...one, backup: null }))}>
                    Fire backup
                  </button>
                </div>
              </fieldset>
            ) : null}
          </Fragment>
        );
      }),
    };
  }

  const start = async () => {
    if (waits) {
      return;
    }
    setBusy(true);
    setRefusal(null);
    const answer = await ask(bridge, null, {
      call: "projectStart",
      dir: dir.trim(),
      name: name.trim() === "" ? null : name.trim(),
      members: [
        ...(hasChief ? [specOf(chief, "chief")] : []),
        ...leads.map(({ draft }) => specOf(draft, "lead")),
        ...(hasCounsel ? [specOf(counsel, "counsel")] : []),
        // A backup comes after its member: its role is its member's, and its tier.
        ...expandedWorkers.flatMap(({ draft, backup, names }) => [
          ...names.map((instanceName) => ({ ...specOf(draft, "taking"), name: instanceName })),
          ...(backup && names[0] ? [{ ...specOf({ ...backup, role: draft.role, tier: "" }, "taking"), backupOf: names[0] }] : []),
        ]),
      ],
      ...(specsOverride ? { specs: specsOverride } : {}),
    });
    setBusy(false);
    if (!answer.ok) {
      setRefusal(answer.why);
      return;
    }
    if (answer.reply.reply === "projectStarted") {
      const { project, chief_failed, not_started } = answer.reply;
      const failed = [...(chief_failed === null ? [] : [`its Chief: ${chief_failed}`]), ...not_started.map((one) => `${one.member}: ${one.why}`)];
      onStarted(project, failed.length === 0 ? `${project.name} is started.` : `${project.name} is added, and could not be started: ${failed.join("; ")}`);
    }
    onClose();
  };

  return (
    <Dialog kind="wide" labelledBy="new-project-title" onClose={onClose}>
      <form
        className="dialog-form"
        onSubmit={(event) => {
          event.preventDefault();
          void start();
        }}
      >
        <div className="dialog-header">
          <h2 id="new-project-title">New project</h2>
          <p className="dialog-help">A project is a folder. Every team member works in it, beside you. ConsensFlow makes no copy of it and runs no git in it.</p>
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
            <input name="name" value={name} onChange={(event) => setName(event.target.value)} maxLength={NAME_MOST} placeholder={nameFromFolder(dir.trim()) || "the folder's name, when left empty"} autoComplete="off" spellCheck={false} />
          </label>
        </div>
        {browsingRemote ? (
          <FolderPickerDialog
            bridge={bridge}
            initialPath={dir}
            hostLabel={hostLabel}
            onPick={(picked) => setDir(picked)}
            onClose={() => setBrowsingRemote(false)}
          />
        ) : null}
        <fieldset className="project-section">
          <legend>Leadership</legend>
          <p className="dialog-help">
            The Chief runs the whole project; up to {LEADS_MOST} leads each own their features and share the workers; an optional Counsel advises only you (read-only, approval-gated messages to Chief or leads). Their terminals start with the project.
          </p>
          <div className="leadership-grid leadership-grid-edit">
            {hasChief ? (
              <div className="leader-card" data-role="chief">
                <div className="leader-card-head">
                  <div className="leader-card-title">
                    <span className="member-name">Chief of Staff</span>
                    <span className="leader-badge">the Chief</span>
                  </div>
                  <button type="button" className="slot-fire" aria-label="Fire Chief" onClick={() => setHasChief(false)}>
                    Fire Chief
                  </button>
                </div>
                <div className="leader-fields">
                  <MemberFields draft={chief} harnesses={harnesses} models={models} onChange={setChief} about="the Chief" />
                  <OwnHands draft={chief} onChange={setChief} about="the Chief" />
                </div>
              </div>
            ) : (
              <div className="leader-empty" data-role="chief">
                <span className="leader-empty-label">the Chief</span>
                <button type="button" className="quiet-button" onClick={() => setHasChief(true)}>
                  Hire Chief
                </button>
              </div>
            )}
            {leads.map(({ id, draft: lead }, at) => (
              <div key={id} className="leader-card" data-role="lead" data-lead-index={at}>
                <div className="leader-card-head">
                  <span className="member-name">Lead {at + 1}</span>
                  <button type="button" className="slot-fire" aria-label={`Fire lead ${at + 1}`} onClick={() => setLeads((was) => was.filter((one) => one.id !== id))}>
                    Fire Lead
                  </button>
                </div>
                <div className="leader-fields">
                  <label>
                    Name
                    <input
                      aria-label={`Name of lead ${at + 1}`}
                      value={lead.name}
                      onChange={(event) => setLeads((was) => was.map((one) => (one.id === id ? { ...one, draft: { ...one.draft, name: event.target.value } } : one)))}
                      required
                      autoComplete="off"
                      spellCheck={false}
                    />
                  </label>
                  <MemberFields
                    draft={lead}
                    harnesses={harnesses}
                    models={models}
                    onChange={(now) => setLeads((was) => was.map((one) => (one.id === id ? { ...one, draft: now } : one)))}
                    about={`lead ${at + 1}`}
                  />
                  <OwnHands
                    draft={lead}
                    onChange={(now) => setLeads((was) => was.map((one) => (one.id === id ? { ...one, draft: now } : one)))}
                    about={`lead ${at + 1}`}
                  />
                </div>
              </div>
            ))}
            {leads.length < LEADS_MOST ? (
              <div className="leader-empty" data-role="lead">
                <span className="leader-empty-label">Lead</span>
                <button
                  type="button"
                  className="quiet-button"
                  onClick={() => setLeads((was) => [...was, { id: allocId(), draft: emptyDraft(nextName("lead", was.map((one) => one.draft.name))) }])}
                >
                  Hire Lead
                </button>
              </div>
            ) : null}
            {hasCounsel ? (
              <div className="leader-card" data-role="counsel">
                <div className="leader-card-head">
                  <div className="leader-card-title">
                    <span className="member-name">Counsel</span>
                    <span className="leader-badge">your advisor</span>
                  </div>
                  <button type="button" className="slot-fire" aria-label="Fire Counsel" onClick={() => setHasCounsel(false)}>
                    Fire Counsel
                  </button>
                </div>
                <div className="leader-fields">
                  <label>
                    Name
                    <input
                      aria-label="Name of Counsel"
                      value={counsel.name}
                      onChange={(event) => setCounsel((was) => ({ ...was, name: event.target.value }))}
                      required
                      autoComplete="off"
                      spellCheck={false}
                    />
                  </label>
                  <MemberFields draft={counsel} harnesses={harnesses} models={models} onChange={setCounsel} about="Counsel" />
                  <p className="dialog-help">Read-only advisor. Messages to Chief or leads wait for your approval.</p>
                </div>
              </div>
            ) : (
              <div className="leader-empty" data-role="counsel">
                <span className="leader-empty-label">Counsel (your advisor)</span>
                <button
                  type="button"
                  className="quiet-button"
                  onClick={() => {
                    setCounsel(emptyDraft("counsel"));
                    setHasCounsel(true);
                  }}
                >
                  Hire Counsel
                </button>
              </div>
            )}
          </div>
        </fieldset>
        <fieldset className="project-section">
          <legend>The team that takes tasks</legend>
          <p className="dialog-help">
            Each slot holds up to {SLOT_INSTANCES_MOST} parallel instances (1 for image designer). Each instance runs one active task at a time in the project&apos;s folder; routed tasks fan out across free instances and wait in FIFO line when all are busy. More can be hired later in Project settings.
          </p>
          <SlotGrid
            cards={newCards}
            forms={newForms}
            onHire={(role, tier) =>
              setWorkers((was) => {
                const slotLimit = role === "designer" ? 1 : SLOT_INSTANCES_MOST;
                const currentInSlot = was
                  .filter((one) => one.draft.role === role && (role === "designer" || one.draft.tier === (tier ?? "")))
                  .reduce((sum, one) => sum + (role === "designer" ? 1 : one.count), 0);
                if (currentInSlot >= slotLimit) {
                  return was;
                }
                return [
                  ...was,
                  {
                    id: allocId(),
                    draft: {
                      ...emptyDraft(nextName(NAME_PREFIX[role], usedNamesSoFar)),
                      role,
                      tier: tier ?? "",
                    },
                    count: 1,
                    backup: null,
                  },
                ];
              })
            }
            onFire={fireNew}
            onBackup={(memberName, what) =>
              setWorkers((was) =>
                was.map((one) =>
                  one.draft.name !== memberName
                    ? one
                    : { ...one, backup: what === "remove" ? null : (one.backup ?? { ...emptyDraft(`${memberName}-backup`.slice(0, 32)), role: one.draft.role }) },
                ),
              )
            }
          />
        </fieldset>
        <SpecsSection bridge={bridge} onDraftChange={setSpecsOverride} />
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
        {nobody ? (
          <p className="dialog-note" role="status">
            Hire the Chief or a lead: someone for you to brief.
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
          <button type="submit" className="primary-button" disabled={busy || nobody || waits !== null}>
            Start project
          </button>
        </div>
      </form>
    </Dialog>
  );
}
