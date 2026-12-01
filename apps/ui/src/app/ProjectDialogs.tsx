import { useEffect, useRef, useState } from "react";
import type { BoardView } from "../bindings/BoardView";
import type { HarnessView } from "../bindings/HarnessView";
import type { ProjectView } from "../bindings/ProjectView";
import type { MemberRole } from "../bindings/MemberRole";
import type { MemberView } from "../bindings/MemberView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import { Dialog } from "./parts";
import { argsFromLines, DESCRIPTION_MOST, draftOf, NAME_MOST, nameFromFolder, type MemberDraft, specOf } from "./projectForms";
import { harnessName } from "./words";

/** The harnesses this host runs, asked for as a dialog opens. */
function useHarnesses(bridge: Bridge): { harnesses: HarnessView[] | null; problem: string | null } {
  const [harnesses, setHarnesses] = useState<HarnessView[] | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  useEffect(() => {
    let current = true;
    void ask(bridge, null, { call: "harnesses" }).then((answer) => {
      if (!current) {
        return;
      }
      if (answer.ok && answer.reply.reply === "harnesses") {
        setHarnesses(answer.reply.harnesses);
      } else {
        setProblem(answer.ok ? "the host answered something else" : answer.why);
      }
    });
    return () => {
      current = false;
    };
  }, [bridge]);
  return { harnesses, problem };
}

/**
 * A dialog of one line of text for a project, its name or its description: Enter saves it,
 * Escape or Cancel leaves it as it was. What the board refuses is said under the field,
 * which keeps what was typed.
 */
export function FieldDialog({
  title,
  help,
  label,
  start,
  most,
  required,
  save,
  onSave,
  onClose,
}: {
  title: string;
  help: string;
  label: string;
  start: string;
  most: number;
  required: boolean;
  save: string;
  /** Saves the text; answers with what was refused, or nothing when it went through. */
  onSave: (text: string) => Promise<string | null>;
  onClose: () => void;
}) {
  const [text, setText] = useState(start);
  const [refusal, setRefusal] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const field = useRef<HTMLInputElement>(null);
  // Opened on what the project has now, the text selected to be typed over.
  useEffect(() => {
    field.current?.select();
  }, []);
  const submit = async () => {
    setBusy(true);
    const refused = await onSave(text);
    setBusy(false);
    if (refused === null) {
      onClose();
    } else {
      setRefusal(refused);
    }
  };
  return (
    <Dialog kind="settings" labelledBy="field-title" onClose={onClose}>
      <form
        className="dialog-form"
        onSubmit={(event) => {
          event.preventDefault();
          void submit();
        }}
      >
        <h2 id="field-title">{title}</h2>
        <p className="dialog-help">{help}</p>
        <label>
          {label}
          <input ref={field} value={text} onChange={(event) => setText(event.target.value)} required={required} maxLength={most} autoComplete="off" spellCheck={false} autoFocus />
        </label>
        {refusal ? (
          <p className="dialog-refusal" role="alert">
            {refusal}
          </p>
        ) : null}
        <div className="dialog-actions">
          <button type="button" className="quiet-button" onClick={onClose}>
            Cancel
          </button>
          <button type="submit" className="primary-button" disabled={busy}>
            {save}
          </button>
        </div>
      </form>
    </Dialog>
  );
}

/** Rename a project: the name it is shown by. Its folder and its short name stay. */
export function RenameDialog({ bridge, project, onSaid, onClose }: { bridge: Bridge; project: ProjectView; onSaid: (words: string) => void; onClose: () => void }) {
  return (
    <FieldDialog
      title="Rename project"
      help={`The name shows in the list and over the board. The project's folder stays where it is, and so does everything in it. For cf4 it stays ${project.slug}.`}
      label="Name"
      start={project.name}
      most={NAME_MOST}
      required
      save="Rename"
      onSave={async (text) => {
        const answer = await ask(bridge, project.slug, { call: "projectRename", name: text.trim() });
        if (!answer.ok) {
          return answer.why;
        }
        if (answer.reply.reply === "projectRenamed") {
          const { project: now, was } = answer.reply;
          onSaid(was === now.name ? `${now.name} keeps its name.` : `${was} is now ${now.name}.`);
        }
        return null;
      }}
      onClose={onClose}
    />
  );
}

/** One line under a project's name in the list, the person's alone. */
export function DescribeDialog({ bridge, project, onSaid, onClose }: { bridge: Bridge; project: ProjectView; onSaid: (words: string) => void; onClose: () => void }) {
  return (
    <FieldDialog
      title="Project description"
      help="One line under the project's name in the list, for you alone: no agent is told it. Leave it empty to take it away."
      label="Description"
      start={project.description ?? ""}
      most={DESCRIPTION_MOST}
      required={false}
      save="Save"
      onSave={async (text) => {
        const answer = await ask(bridge, project.slug, { call: "projectDescribe", description: text.trim() });
        if (!answer.ok) {
          return answer.why;
        }
        if (answer.reply.reply === "projectDescribed") {
          const now = answer.reply.project;
          onSaid(now.description === null ? `${now.name} has no description.` : `The description of ${now.name} is saved.`);
        }
        return null;
      }}
      onClose={onClose}
    />
  );
}

/** What a member runs on: its harness, its model, and the person's own arguments. */
export function MemberFields({ draft, harnesses, onChange, about }: { draft: MemberDraft; harnesses: HarnessView[] | null; onChange: (draft: MemberDraft) => void; about: string }) {
  const known = harnesses ?? [];
  // A member on a harness this host does not list is still shown as it is.
  const listed = known.some((one) => one.id === draft.harness) || draft.harness === "" ? known : [...known, { id: draft.harness, installed: false }];
  return (
    <>
      <label>
        Harness
        <select aria-label={`Harness for ${about}`} value={draft.harness} onChange={(event) => onChange({ ...draft, harness: event.target.value })} required>
          {draft.harness === "" ? <option value="">choose one</option> : null}
          {listed.map((one) => (
            <option key={one.id} value={one.id}>
              {harnessName(one.id)}
              {one.installed ? "" : " (not found on this computer)"}
            </option>
          ))}
        </select>
      </label>
      <label>
        Model
        <input aria-label={`Model for ${about}`} value={draft.model} onChange={(event) => onChange({ ...draft, model: event.target.value })} placeholder="the harness's own, when left empty" autoComplete="off" spellCheck={false} />
      </label>
      <label className="member-args">
        Your own arguments for the harness, one on each line
        <textarea aria-label={`Arguments for ${about}`} value={draft.args} onChange={(event) => onChange({ ...draft, args: event.target.value })} rows={3} spellCheck={false} placeholder={"--permission-mode\nacceptEdits"} />
      </label>
    </>
  );
}

const emptyDraft = (name: string): MemberDraft => ({ name, harness: "", model: "", args: "" });

/** A new project: its folder, its name, its Chief and its workers, started together. */
export function NewProjectDialog({
  bridge,
  chooseFolder,
  onStarted,
  onClose,
}: {
  bridge: Bridge;
  /** Asks the person for a folder with the system's own dialog; not there in a browser. */
  chooseFolder?: (() => Promise<string | null>) | undefined;
  onStarted: (project: ProjectView, said: string) => void;
  onClose: () => void;
}) {
  const { harnesses, problem: harnessProblem } = useHarnesses(bridge);
  const [dir, setDir] = useState("");
  const [name, setName] = useState("");
  const [chief, setChief] = useState<MemberDraft>(emptyDraft("chief"));
  const [workers, setWorkers] = useState<MemberDraft[]>([]);
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);

  const start = async () => {
    setBusy(true);
    setRefusal(null);
    const answer = await ask(bridge, null, {
      call: "projectStart",
      dir: dir.trim(),
      name: name.trim() === "" ? null : name.trim(),
      members: [specOf(chief, "chief"), ...workers.map((worker) => specOf(worker, "worker"))],
    });
    setBusy(false);
    if (!answer.ok) {
      setRefusal(answer.why);
      return;
    }
    if (answer.reply.reply === "projectStarted") {
      const { project, chief_failed } = answer.reply;
      onStarted(project, chief_failed === null ? `${project.name} is started.` : `${project.name} is added, and its Chief could not be started: ${chief_failed}`);
    }
    onClose();
  };

  return (
    <Dialog labelledBy="new-project-title" onClose={onClose}>
      <form
        className="dialog-form"
        onSubmit={(event) => {
          event.preventDefault();
          void start();
        }}
      >
        <h2 id="new-project-title">New project</h2>
        <p className="dialog-help">A project is a folder. Every team member works in it, beside you. ConsensFlow makes no copy of it and runs no git in it.</p>
        <label>
          Project folder
          <span className="folder-pick">
            <input name="directory" value={dir} onChange={(event) => setDir(event.target.value)} required placeholder="/Users/you/work/project" autoComplete="off" spellCheck={false} autoFocus />
            {chooseFolder ? (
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
        <fieldset className="chief-pick">
          <legend>The Chief</legend>
          <p className="dialog-help">The Chief is the one you talk to. It works in the project's own folder, writes the tasks and gives them to the workers. Its terminal is started with the project.</p>
          <MemberFields draft={chief} harnesses={harnesses} onChange={setChief} about="the Chief" />
        </fieldset>
        <fieldset className="project-section">
          <legend>Workers</legend>
          <p className="dialog-help">A worker does one task at a time, in that task's own copy of the project. More can be added later, in Project settings.</p>
          {workers.map((worker, at) => (
            <fieldset key={at} className="staff-add">
              <legend>Worker {at + 1}</legend>
              <label>
                Name
                <input aria-label={`Name of worker ${at + 1}`} value={worker.name} onChange={(event) => setWorkers((was) => was.map((one, i) => (i === at ? { ...one, name: event.target.value } : one)))} required autoComplete="off" spellCheck={false} />
              </label>
              <MemberFields draft={worker} harnesses={harnesses} onChange={(now) => setWorkers((was) => was.map((one, i) => (i === at ? now : one)))} about={`worker ${at + 1}`} />
              <button type="button" className="quiet-button" onClick={() => setWorkers((was) => was.filter((_, i) => i !== at))}>
                Take out
              </button>
            </fieldset>
          ))}
          <div>
            <button type="button" className="quiet-button" onClick={() => setWorkers((was) => [...was, emptyDraft(`w${was.length + 1}`)])}>
              Add a worker
            </button>
          </div>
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
        <div className="dialog-actions">
          <button type="button" className="quiet-button" onClick={onClose}>
            Cancel
          </button>
          <button type="submit" className="primary-button" disabled={busy}>
            Start project
          </button>
        </div>
      </form>
    </Dialog>
  );
}

/** A project's settings: its staff. Its name and description are in its menu. */
export function ProjectSettingsDialog({ bridge, board, onChanged, onClose }: { bridge: Bridge; board: BoardView; onChanged: () => void; onClose: () => void }) {
  const { harnesses, problem: harnessProblem } = useHarnesses(bridge);
  const project = board.project;
  const members = [...board.members.filter((member) => member.role === "chief"), ...board.members.filter((member) => member.role !== "chief")];
  const hasChief = members.some((member) => member.role === "chief");
  // The member whose form is open, or "new" for the one being added.
  const [open, setOpen] = useState<{ member: string | null; draft: MemberDraft; role: MemberRole } | null>(null);
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  const [said, setSaid] = useState<string | null>(null);

  const save = async () => {
    if (!open) {
      return;
    }
    setBusy(true);
    setRefusal(null);
    setSaid(null);
    const spec = specOf(open.draft, open.role);
    const answer =
      open.member === null
        ? await ask(bridge, project.slug, { call: "memberAdd", name: spec.name, role: spec.role, harness: spec.harness, model: spec.model, args: spec.args })
        : await ask(bridge, project.slug, { call: "memberChange", name: open.member, harness: spec.harness, model: spec.model, args: spec.args });
    setBusy(false);
    if (!answer.ok) {
      setRefusal(answer.why);
      return;
    }
    if (answer.reply.reply === "memberChanged") {
      const now = answer.reply.member;
      setSaid(`${now.name} runs on ${harnessName(now.harness)} from its next start.${now.running ? " The terminal it has now goes on as it was started: Stop it and Start it to change it now." : ""}`);
    } else if (answer.reply.reply === "member") {
      setSaid(`${answer.reply.member.name} is on the board.`);
    }
    setOpen(null);
    onChanged();
  };

  return (
    <Dialog labelledBy="project-settings-title" onClose={onClose}>
      <div className="dialog-form">
        <h2 id="project-settings-title">Project settings</h2>
        <p className="dialog-help">
          {project.name}, in {project.dir}. Its name and its description are changed from its menu in the list of projects: right-click it there.
        </p>
        <fieldset className="project-section">
          <legend>Team</legend>
          <p className="dialog-help">Everyone on the project's team: who it is and what it runs on. A change is what a team member runs on from its next start; a terminal that is running goes on as it was started.</p>
          {members.length === 0 ? <p className="dialog-note">No team members yet.</p> : null}
          {members.length > 0 ? (
            <table className="staff">
              <thead>
                <tr>
                  <th scope="col">Team member</th>
                  <th scope="col">Runs on</th>
                  <th scope="col">Arguments</th>
                  <th scope="col">
                    <span className="visually-hidden">Change</span>
                  </th>
                </tr>
              </thead>
              <tbody>
                {members.map((member) => (
                  <MemberLine key={member.name} member={member} onEdit={() => setOpen({ member: member.name, draft: draftOf(member), role: member.role })} />
                ))}
              </tbody>
            </table>
          ) : null}
          {open ? (
            <form
              className="staff-add"
              onSubmit={(event) => {
                event.preventDefault();
                void save();
              }}
            >
              <span className="staff-add-title">{open.member === null ? (open.role === "chief" ? "Add the Chief" : "Add a worker") : `Change ${open.member}`}</span>
              {open.member === null ? (
                <label>
                  Name
                  <input aria-label="Name of the team member" value={open.draft.name} onChange={(event) => setOpen({ ...open, draft: { ...open.draft, name: event.target.value } })} required autoComplete="off" spellCheck={false} autoFocus />
                </label>
              ) : null}
              <MemberFields draft={open.draft} harnesses={harnesses} onChange={(draft) => setOpen({ ...open, draft })} about={open.member ?? "the new team member"} />
              <button type="submit" className="primary-button" disabled={busy}>
                {open.member === null ? "Add" : "Save"}
              </button>
              <button type="button" className="quiet-button" onClick={() => setOpen(null)}>
                Cancel
              </button>
            </form>
          ) : (
            <div className="staff-tools">
              <button type="button" className="quiet-button" onClick={() => setOpen({ member: null, draft: emptyDraft(`w${members.filter((member) => member.role !== "chief").length + 1}`), role: "worker" })}>
                Add a worker
              </button>
              {hasChief ? null : (
                <button type="button" className="quiet-button" onClick={() => setOpen({ member: null, draft: emptyDraft("chief"), role: "chief" })}>
                  Add the Chief
                </button>
              )}
            </div>
          )}
          {said ? (
            <p className="dialog-note" role="status">
              {said}
            </p>
          ) : null}
          {refusal ? (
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
        <div className="dialog-actions">
          <button type="button" className="quiet-button" onClick={onClose}>
            Close
          </button>
        </div>
      </div>
    </Dialog>
  );
}

function MemberLine({ member, onEdit }: { member: MemberView; onEdit: () => void }) {
  const args = argsFromLines(member.args.join("\n"));
  return (
    <tr>
      <td>
        <span className="member-name">{member.role === "chief" ? "Chief of Staff" : `@${member.name}`}</span>
        <span className="member-meta">{member.role === "chief" ? ` ${member.name}` : ` ${member.role}`}</span>
      </td>
      <td className="member-meta">
        {harnessName(member.harness)}
        {member.model ? ` · ${member.model}` : ""}
      </td>
      <td className="member-meta member-args">{args.length === 0 ? "none" : args.join(" ")}</td>
      <td>
        <button type="button" className="quiet-button" onClick={onEdit} aria-label={`Change ${member.name}`}>
          Change
        </button>
      </td>
    </tr>
  );
}
