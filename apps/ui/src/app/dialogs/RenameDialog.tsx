import type { ProjectView } from "../../bindings/ProjectView";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { NAME_MOST, threadLabel, threadName } from "../projectForms";
import { FieldDialog } from "./FieldDialog";

/** Rename a thread, or the project its threads are of (`workspace: true`). Its folder and short name stay. */
export function RenameDialog({
  bridge,
  project,
  projects = [],
  workspace = false,
  onSaid,
  onClose,
}: {
  bridge: Bridge;
  project: ProjectView;
  projects?: readonly ProjectView[];
  /** When true, renames the parent workspace across all of its threads (`workspace: true`). */
  workspace?: boolean;
  onSaid: (words: string) => void;
  onClose: () => void;
}) {
  const projectName = (one: ProjectView) => one.workspace?.name ?? one.name;
  const initialName = workspace ? projectName(project) : threadName(project);
  const label = threadLabel(projects, project);
  const title = workspace ? "Rename project" : "Rename thread";
  const help = workspace
    ? "Threads that match the project name appear as Main and follow future project renames. Folders and cf4 slugs stay the same."
    : `Renaming ${label} keeps the project name and folder. A thread named after its project appears as Main. For cf4 it stays ${project.slug}.`;
  return (
    <FieldDialog
      title={title}
      help={help}
      label="Name"
      start={initialName}
      most={NAME_MOST}
      required
      save="Rename"
      onSave={async (text) => {
        // Main can be the display name of a thread stored under the workspace name.
        if (!workspace && text.trim() === initialName) return null;
        const answer = await ask(
          bridge,
          project.slug,
          workspace ? { call: "projectRename", name: text.trim(), workspace: true } : { call: "projectRename", name: text.trim() },
        );
        if (!answer.ok) {
          return answer.why;
        }
        if (answer.reply.reply === "projectRenamed") {
          const { project: now, was } = answer.reply;
          const nowName = workspace ? projectName(now) : threadLabel(projects, now);
          const previous = workspace ? was : label;
          onSaid(previous === nowName ? `${nowName} keeps its name.` : `${previous} is now ${nowName}.`);
        }
        return null;
      }}
      onClose={onClose}
    />
  );
}
