import { Fragment, useRef, useState } from "react";
import type { ProjectView } from "../../bindings/ProjectView";
import type { SpecsOverride } from "../../bindings/SpecsOverride";
import type { Tier } from "../../bindings/Tier";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import type { HostIdentityInfo } from "../../host/link";
import { pickWaits, useModels } from "../models";
import { Dialog } from "../parts";
import {
  designerHarness,
  expandInstanceNames,
  hasTier,
  type MemberDraft,
  NAME_MOST,
  NAME_PREFIX,
  nameFromFolder,
  SLOT_INSTANCES_MOST,
  SLOT_ROLES,
  slotCap,
  type SlotRole,
  specOf,
} from "../projectForms";
import { type SlotCard, SlotGrid, type SlotOpenForm, slotWords } from "../SlotGrid";
import { harnessName } from "../words";
import { FolderPickerDialog } from "./FolderPickerDialog";
import { emptyDraft, MemberFields, nextName, OwnHands, useHarnesses } from "./MemberFields";
import { SpecsSection } from "./SpecsSection";

interface KeyedCounsel {
  id: number;
  draft: MemberDraft;
}

interface KeyedSlot {
  id: number;
  draft: MemberDraft;
  count: number;
  /** Per-instance backups keyed by expanded primary handle (supports batch `1×–5×` slots). */
  backups: Record<string, MemberDraft>;
}

const COUNSEL_CAP = slotCap("counsel");

/**
 * New project dialog: folder, name, Leadership (mandatory Chief + 0..2 Counsels), and Team slots
 * (`1×–5×` tier-less Leads with backups first, then task-taking roles).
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
  chooseFolder?: (() => Promise<string | null>) | undefined;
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
  const [chief, setChief] = useState<MemberDraft>(emptyDraft("chief"));
  const [counsels, setCounsels] = useState<KeyedCounsel[]>([]);
  const [slots, setSlots] = useState<KeyedSlot[]>([]);
  const setSlotById = (id: number, change: (was: KeyedSlot) => KeyedSlot) =>
    setSlots((was) => was.map((one) => (one.id === id ? change(one) : one)));
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);

  const usedNamesSoFar: string[] = [
    chief.name.trim(),
    ...counsels.map(({ draft }) => draft.name.trim()),
  ].filter(Boolean);
  const expandedSlots = slots.map((entry) => {
    const cap = slotCap(entry.draft.role);
    const count = cap <= 1 ? 1 : Math.max(1, Math.min(cap, entry.count));
    const names = expandInstanceNames(entry.draft.name, count, usedNamesSoFar);
    usedNamesSoFar.push(...names);
    for (const instanceName of names) {
      const bk = entry.backups[instanceName];
      if (bk?.name.trim()) {
        usedNamesSoFar.push(bk.name.trim());
      }
    }
    return { ...entry, count, names };
  });

  // Every configured member (including Counsels, Leads, and per-instance backups) must have a picked model.
  const waits =
    [
      { about: "the Chief", draft: chief },
      ...counsels.map(({ draft }, at) => ({
        about: counsels.length > 1 ? `Counsel ${at + 1}` : "Counsel",
        draft,
      })),
      ...expandedSlots.flatMap(({ draft, backups, names }, at) => [
        ...(draft.role === "designer" ? [] : [{ about: draft.role === "lead" ? `lead ${at + 1}` : `worker ${at + 1}`, draft }]),
        ...names.flatMap((instanceName) => {
          const bk = backups[instanceName];
          return bk ? [{ about: `the backup of ${instanceName}`, draft: bk }] : [];
        }),
      ]),
    ]
      .map(({ about, draft }) => {
        const why = pickWaits(draft, models.reads[draft.harness], null);
        return why ? `${about[0]?.toUpperCase()}${about.slice(1)}: ${why}` : null;
      })
      .find((why) => why !== null) ?? null;

  const designerId = designerHarness(harnesses ?? undefined);
  const newCards: SlotCard[] = expandedSlots.flatMap(({ draft, backups, names }) =>
    hasTier(draft.role) && draft.tier === ""
      ? []
      : names.map((instanceName) => ({
          name: instanceName,
          role: draft.role,
          tier: hasTier(draft.role) ? (draft.tier as Tier) : null,
          runsOn: [
            harnessName(draft.role === "designer" ? designerId : draft.harness),
            draft.role === "designer" ? null : draft.model,
            draft.role === "designer" ? null : draft.effort,
          ]
            .filter(Boolean)
            .join(" · "),
          state: draft.role === "lead" ? "starts on demand" : "ready for tasks",
          backup: backups[instanceName]?.name ?? null,
        })),
  );

  const fireNew = (card: SlotCard) => {
    const match = expandedSlots.find((entry) => entry.names.includes(card.name));
    if (!match) {
      return;
    }
    setSlots((was) =>
      match.count > 1
        ? was.map((one) => {
            if (one.id !== match.id) return one;
            const nextBackups = { ...one.backups };
            const dropped = match.names[match.names.length - 1];
            if (dropped) delete nextBackups[dropped];
            return { ...one, count: Math.max(1, one.count - 1), backups: nextBackups };
          })
        : was.filter((one) => one.id !== match.id),
    );
  };

  const newForms: Partial<Record<SlotRole, SlotOpenForm>> = {};
  for (const { role } of SLOT_ROLES) {
    const here = expandedSlots.flatMap((entry, at) => (entry.draft.role === role ? [{ ...entry, at }] : []));
    if (here.length === 0) {
      continue;
    }
    const last = here[here.length - 1];
    const cap = slotCap(role);
    const tierless = !hasTier(role);
    newForms[role] = {
      tier: last && !tierless && last.draft.tier !== "" ? (last.draft.tier as Tier) : null,
      content: here.map(({ id, draft, backups, count, names, at }) => {
        const slot = slotWords(draft.role, tierless || draft.tier === "" ? null : (draft.tier as Tier));
        const otherInSlot =
          cap <= 1
            ? 0
            : expandedSlots
                .filter((w) => w.id !== id && w.draft.role === draft.role && (tierless || w.draft.tier === draft.tier))
                .reduce((sum, w) => sum + w.count, 0);
        const maxCount = cap <= 1 ? 1 : Math.max(1, cap - otherInSlot);
        const aboutLabel = draft.role === "lead" ? `lead ${at + 1}` : `worker ${at + 1}`;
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
              {maxCount > 1 ? (
                <div className="slot-count-field">
                  <span>Instances</span>
                  <div className="slot-count-picker" role="group" aria-label={`Instances for ${aboutLabel}`}>
                    {Array.from({ length: maxCount }, (_, idx) => idx + 1).map((n) => (
                      <button
                        key={n}
                        type="button"
                        className="slot-count-btn"
                        aria-pressed={count === n}
                        onClick={() => setSlotById(id, (one) => ({ ...one, count: n }))}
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
                onChange={(now) => setSlotById(id, (one) => ({ ...one, draft: now }))}
                about={aboutLabel}
                designer={draft.role === "designer"}
              />
              {names.length > 1 ? (
                <p className="dialog-note slot-names-preview">Creates: {names.map((n) => `@${n}`).join(", ")}</p>
              ) : null}
              <div className="staff-add-actions">
                <button type="button" className="quiet-button" onClick={() => setSlots((was) => was.filter((one) => one.id !== id))}>
                  Remove
                </button>
              </div>
            </fieldset>
            {names.map((instanceName) => {
              const backup = backups[instanceName];
              if (!backup) return null;
              return (
                <fieldset key={`${id}:bk:${instanceName}`} className="staff-add">
                  <legend>Backup for @{instanceName}</legend>
                  <label>
                    Name
                    <input
                      aria-label={`Name of the backup of ${instanceName}`}
                      value={backup.name}
                      onChange={(event) =>
                        setSlotById(id, (one) => ({
                          ...one,
                          backups: { ...one.backups, [instanceName]: { ...backup, name: event.target.value } },
                        }))
                      }
                      required
                      autoComplete="off"
                      spellCheck={false}
                    />
                  </label>
                  <MemberFields
                    draft={backup}
                    harnesses={harnesses}
                    models={models}
                    onChange={(now) =>
                      setSlotById(id, (one) => ({
                        ...one,
                        backups: { ...one.backups, [instanceName]: now },
                      }))
                    }
                    about={`the backup of ${instanceName}`}
                  />
                  <div className="staff-add-actions">
                    <button
                      type="button"
                      className="quiet-button"
                      onClick={() =>
                        setSlotById(id, (one) => {
                          const next = { ...one.backups };
                          delete next[instanceName];
                          return { ...one, backups: next };
                        })
                      }
                    >
                      Remove backup
                    </button>
                  </div>
                </fieldset>
              );
            })}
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
        specOf(chief, "chief"),
        ...counsels.map(({ draft }) => specOf(draft, "counsel")),
        ...expandedSlots.flatMap(({ draft, backups, names }) => {
          const kind = draft.role === "lead" ? "lead" : "taking";
          return [
            ...names.map((instanceName) => ({ ...specOf(draft, kind), name: instanceName })),
            ...names.flatMap((instanceName) => {
              const bk = backups[instanceName];
              return bk
                ? [{ ...specOf({ ...bk, role: draft.role, tier: "" }, kind), backupOf: instanceName, tier: null }]
                : [];
            }),
          ];
        }),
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
            Every project has one Chief of Staff and up to {COUNSEL_CAP} optional read-only Counsels (private advisors; drafts to Chief wait for your approval).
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
                <MemberFields draft={chief} harnesses={harnesses} models={models} onChange={setChief} about="the Chief" />
                <OwnHands draft={chief} onChange={setChief} about="the Chief" />
              </div>
            </div>
            {counsels.map(({ id, draft: counsel }, at) => {
              const label = counsels.length > 1 ? `Counsel ${at + 1}` : "Counsel";
              return (
                <div key={id} className="leader-card" data-role="counsel">
                  <div className="leader-card-head">
                    <div className="leader-card-title">
                      <span className="member-name">{label}</span>
                      <span className="leader-badge">read-only</span>
                    </div>
                    <button
                      type="button"
                      className="slot-fire"
                      aria-label={`Fire ${label}`}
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
                    />
                    <p className="dialog-help">Read-only advisor. Drafts to Chief require your approval.</p>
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
                    const taken = counsels.map((c) => c.draft.name);
                    const suggested = taken.includes("counsel") ? nextName("counsel", [...taken, "counsel1"]) : "counsel";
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
            Each multi-instance slot holds up to {SLOT_INSTANCES_MOST} instances (1 for image designer). Leads are long-lived coordinators that start on demand and share one FIFO feature queue; taking roles open a terminal per task.
          </p>
          <SlotGrid
            cards={newCards}
            forms={newForms}
            onHire={(role, tier) =>
              setSlots((was) => {
                const limit = slotCap(role);
                const tierless = !hasTier(role);
                const currentInSlot = was
                  .filter((one) => one.draft.role === role && (tierless || one.draft.tier === (tier ?? "")))
                  .reduce((sum, one) => sum + (limit <= 1 ? 1 : one.count), 0);
                if (currentInSlot >= limit) {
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
                    backups: {},
                  },
                ];
              })
            }
            onFire={fireNew}
            onBackup={(memberName, what) => {
              const target = expandedSlots.find((entry) => entry.names.includes(memberName));
              if (!target) return;
              setSlotById(target.id, (one) => {
                if (what === "remove") {
                  const next = { ...one.backups };
                  delete next[memberName];
                  return { ...one, backups: next };
                }
                return {
                  ...one,
                  backups: {
                    ...one.backups,
                    [memberName]: one.backups[memberName] ?? {
                      ...emptyDraft(`${memberName}-backup`.slice(0, 32)),
                      role: one.draft.role,
                    },
                  },
                };
              });
            }}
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
    </Dialog>
  );
}
