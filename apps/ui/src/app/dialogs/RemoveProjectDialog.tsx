import { useState } from "react";
import type { ProjectView } from "../../bindings/ProjectView";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { Dialog } from "../parts";
import { projectsInFolder, projectsNamed } from "../projectForms";

/**
 * Confirmation dialog for removing a project from ConsensFlow.
 * Ends any running terminals and deletes board/ledger state and host launch files;
 * never touches the project's folder or files on disk, nor another project in that folder.
 */
export function RemoveProjectDialog({
  bridge,
  project,
  projects = [],
  onRemoved,
  onClose,
}: {
  bridge: Bridge;
  project: ProjectView;
  /** Every project listed: those in this one's folder are named as left alone. */
  projects?: readonly ProjectView[] | undefined;
  onRemoved: (words: string) => void;
  onClose: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  const sameFolderPeers = projectsInFolder(projects, project.dir, project.slug);

  const confirm = async () => {
    setBusy(true);
    setRefusal(null);
    const answer = await ask(bridge, project.slug, { call: "projectRemove" });
    setBusy(false);
    if (!answer.ok) {
      setRefusal(answer.why);
      return;
    }
    if (answer.reply.reply === "projectRemoved") {
      const note = answer.reply.all_ended
        ? `Removed ${project.name} from ConsensFlow. Its folder on disk was not touched.`
        : `Removed ${project.name} from ConsensFlow, though some terminal processes could not be confirmed ended.`;
      onRemoved(note);
    } else {
      onRemoved(`Removed ${project.name} from ConsensFlow.`);
    }
    onClose();
  };

  return (
    <Dialog kind="settings" labelledBy="remove-project-title" onClose={onClose}>
      <div className="dialog-form">
        <h2 id="remove-project-title">Remove project</h2>
        <p className="dialog-help">
          Remove <strong>{project.name}</strong> from ConsensFlow? Running terminals for this project will be ended and
          its board, team, tasks, and message history deleted.
        </p>
        <p className="dialog-help">
          Your folder on disk (<code>{project.dir}</code>) and all files inside it will <strong>not</strong> be touched.
        </p>
        {sameFolderPeers.length > 0 ? (
          <p className="dialog-help shared-folder-note" role="note">
            {projectsNamed(sameFolderPeers)} {sameFolderPeers.length === 1 ? "works" : "work"} in this folder too.
            Removing {project.name} ({project.slug}) ends only its own terminals and deletes only its own board rows.
            The folder and {projectsNamed(sameFolderPeers)} are left untouched, and whatever{" "}
            {sameFolderPeers.length === 1 ? "it has" : "they have"} running keeps running.
          </p>
        ) : null}
        {refusal ? (
          <p className="dialog-refusal" role="alert">
            {refusal}
          </p>
        ) : null}
        <div className="dialog-actions">
          <button type="button" className="quiet-button" disabled={busy} autoFocus onClick={onClose}>
            Cancel
          </button>
          <button type="button" className="danger-button" disabled={busy} onClick={() => void confirm()}>
            {busy ? "Removing…" : "Remove project"}
          </button>
        </div>
      </div>
    </Dialog>
  );
}
