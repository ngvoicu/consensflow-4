import type { ProjectView } from "../../bindings/ProjectView";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { DESCRIPTION_MOST } from "../projectForms";
import { FieldDialog } from "./FieldDialog";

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
