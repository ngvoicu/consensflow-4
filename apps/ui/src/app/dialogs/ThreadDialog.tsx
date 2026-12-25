import { useEffect, useId, useRef, useState } from "react";
import type { ProjectView } from "../../bindings/ProjectView";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { Dialog } from "../parts";
import { DESCRIPTION_MOST, NAME_MOST, threadName } from "../projectForms";

export type ThreadMode = "new" | "fork";

function sourceDisplay(one: ProjectView, multiSource: boolean): string {
  return multiSource ? threadName(one) : one.name;
}

function defaultForkName(one: ProjectView, multiSource: boolean): string {
  return `Fork of ${sourceDisplay(one, multiSource)}`.slice(0, NAME_MOST);
}

/**
 * Starts a new thread or forks an existing thread inside the same parent project.
 * New thread copies only team composition and project settings; Fork atomically copies team,
 * memory, native specs, and routines (switched off) with fresh sessions and a written handover.
 */
export function ThreadDialog({
  bridge,
  mode,
  source,
  sources,
  onStarted,
  onClose,
}: {
  bridge: Bridge;
  mode: ThreadMode;
  /** Initial source thread to copy or fork from. */
  source: ProjectView;
  /** Non-archived threads of this parent: when more than one exists, the user can switch source. */
  sources: readonly ProjectView[];
  onStarted: (project: ProjectView, said: string) => void;
  onClose: () => void;
}) {
  const titleId = useId();
  const sourceId = useId();
  const nameId = useId();
  const descId = useId();
  const availableSources = sources.length > 0 ? sources : [source];
  const multiSource = availableSources.length > 1;
  const [selectedSlug, setSelectedSlug] = useState(source.slug);
  const currentSource = availableSources.find((one) => one.slug === selectedSlug) ?? source;
  const sourceLabel = sourceDisplay(currentSource, multiSource);
  const parentName = currentSource.workspace?.name ?? currentSource.name;

  const [name, setName] = useState(() => (mode === "fork" ? defaultForkName(source, multiSource) : ""));
  const [description, setDescription] = useState("");
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  const nameRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    nameRef.current?.focus();
    if (mode === "fork") {
      nameRef.current?.select();
    }
  }, [mode]);

  const changeSource = (nextSlug: string) => {
    const prevDefault = defaultForkName(currentSource, multiSource);
    const nextSource = availableSources.find((one) => one.slug === nextSlug) ?? currentSource;
    setSelectedSlug(nextSlug);
    if (mode === "fork" && name === prevDefault) {
      setName(defaultForkName(nextSource, multiSource));
    }
  };

  const submit = async () => {
    const trimmedName = name.trim();
    if (busy || trimmedName === "") {
      return;
    }
    const trimmedDesc = description.trim();
    setBusy(true);
    setRefusal(null);
    const answer = await ask(bridge, currentSource.slug, {
      call: "projectThreadStart",
      name: trimmedName,
      ...(trimmedDesc ? { description: trimmedDesc } : {}),
      fork: mode === "fork",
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
      const label = project.workspace ? `${project.workspace.name} / ${threadName(project)}` : project.name;
      onStarted(
        project,
        failed.length === 0
          ? `${label} started.`
          : `${label} created, but failed to start: ${failed.join("; ")}`,
      );
    }
    onClose();
  };

  return (
    <Dialog kind="settings" labelledBy={titleId} onClose={onClose} mayClose={() => !busy}>
      <form
        className="dialog-form"
        onSubmit={(event) => {
          event.preventDefault();
          void submit();
        }}
      >
        <div className="dialog-header">
          <h2 id={titleId}>{mode === "fork" ? "Fork thread" : "New thread"}</h2>
          <p className="dialog-help">
            {parentName} · <code>{currentSource.dir}</code>
          </p>
        </div>

        {multiSource ? (
          <label htmlFor={sourceId}>
            {mode === "fork" ? "Fork from" : "Copy team from"}
            <select
              id={sourceId}
              name="source"
              value={currentSource.slug}
              disabled={busy}
              onChange={(event) => changeSource(event.target.value)}
            >
              {availableSources.map((one) => (
                <option key={one.slug} value={one.slug}>
                  {threadName(one)}
                </option>
              ))}
            </select>
          </label>
        ) : null}

        <label htmlFor={nameId}>
          Name
          <input
            ref={nameRef}
            id={nameId}
            name="name"
            value={name}
            onChange={(event) => setName(event.target.value)}
            required
            maxLength={NAME_MOST}
            placeholder={mode === "fork" ? "Fork name" : "e.g. billing, release-prep"}
            autoComplete="off"
            spellCheck={false}
            autoFocus
            disabled={busy}
          />
        </label>

        <label htmlFor={descId}>
          <span>
            Description <span className="field-optional">optional</span>
          </span>
          <input
            id={descId}
            name="description"
            value={description}
            onChange={(event) => setDescription(event.target.value)}
            maxLength={DESCRIPTION_MOST}
            placeholder="One line under the thread in the sidebar"
            autoComplete="off"
            spellCheck={false}
            disabled={busy}
          />
        </label>

        <div className="project-thread-summary" role="note">
          {mode === "fork" ? (
            <>
              <p className="dialog-help">
                Copies team, project memory, native specs, and routines from <strong>{sourceLabel}</strong> into a new
                thread with fresh agent sessions.
              </p>
              <p className="dialog-help">Routines arrive switched off. Tasks and messages stay in {sourceLabel}.</p>
            </>
          ) : (
            <>
              <p className="dialog-help">
                Copies only team composition and project settings from <strong>{sourceLabel}</strong>.
              </p>
              <p className="dialog-help">
                Starts with fresh sessions and empty tasks, messages, memory, specs, and routines.
              </p>
            </>
          )}
        </div>

        <p className="dialog-note shared-folder-note" role="note">
          <strong>Shared folder.</strong> Both threads edit <code>{currentSource.dir}</code> directly at the same time.
          ConsensFlow makes no copies, clones, or git worktrees.
        </p>

        {refusal ? (
          <p className="dialog-refusal" role="alert">
            {refusal}
          </p>
        ) : null}

        <div className="dialog-actions">
          <button type="button" className="quiet-button" disabled={busy} onClick={onClose}>
            Cancel
          </button>
          <button type="submit" className="primary-button" disabled={busy || name.trim() === ""}>
            {mode === "fork" ? (busy ? "Forking…" : "Fork thread") : busy ? "Starting…" : "Start thread"}
          </button>
        </div>
      </form>
    </Dialog>
  );
}
