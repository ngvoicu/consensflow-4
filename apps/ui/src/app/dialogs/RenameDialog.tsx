import type { ProjectView } from "../../bindings/ProjectView";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { NAME_MOST } from "../projectForms";
import { FieldDialog } from "./FieldDialog";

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
