import { useId, useState } from "react";
import type { MemberView } from "../../bindings/MemberView";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { Dialog } from "../parts";
import { memberLine } from "../words";

/** Collapses whitespace on an optional copy source label, matching `cf-engine`'s `counsel_copy`. */
export function normalizeCopySource(source?: string): string | undefined {
  const collapsed = source?.trim().split(/\s+/).filter(Boolean).join(" ") ?? "";
  return collapsed === "" ? undefined : collapsed;
}

/** Formats the exact attributed copy body that the host delivers to the target Counsel. */
export function formatCounselCopyPreview(body: string, sourceLabel?: string): string {
  const trimmed = body.trim();
  const source = normalizeCopySource(sourceLabel);
  const header = source ? `[Copy shared by the user — ${source}]` : "[Copy shared by the user]";
  return trimmed ? `${header}\n\n${trimmed}` : header;
}

/**
 * Explicit user-initiated select -> preview -> confirm -> send-copy dialog (`ITCS-03`).
 * Always previews the exact attributed copy before sending; never grants reciprocal access
 * to another Counsel's history or drafts.
 */
export function CopyToCounselDialog({
  bridge,
  project,
  counsels,
  initialText,
  sourceLabel,
  onSent,
  onClose,
}: {
  bridge: Bridge;
  project: string;
  counsels: MemberView[];
  initialText: string;
  sourceLabel?: string | undefined;
  onSent?: ((messageId: string, to: string) => void) | undefined;
  onClose: () => void;
}) {
  const idPrefix = useId();
  const titleId = `${idPrefix}-title`;
  const targetId = `${idPrefix}-target`;
  const targetAlertId = `${idPrefix}-target-alert`;
  const snippetId = `${idPrefix}-snippet`;
  const isolationId = `${idPrefix}-isolation`;

  const [pickedTarget, setTarget] = useState(counsels[0]?.name ?? "");
  const [hadTargetPicker, setHadTargetPicker] = useState(counsels.length > 1);
  const targetMember = pickedTarget !== "" ? counsels.find((c) => c.name === pickedTarget) : undefined;
  const targetAvailable = targetMember !== undefined;
  const targetLost = pickedTarget !== "" && !targetAvailable;
  const showTargetSelect = counsels.length > 0 && (counsels.length > 1 || !targetAvailable || hadTargetPicker);
  const targetWarning = !targetAvailable
    ? counsels.length === 0
      ? targetLost
        ? `@${pickedTarget} is no longer available. No eligible Counsel seats remain.`
        : "No eligible Counsel seats remain."
      : targetLost
        ? `@${pickedTarget} is no longer available. Select another Counsel target or cancel.`
        : "Select a Counsel target before sending."
    : null;
  const [snippet, setSnippet] = useState(initialText);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const trimmedSnippet = snippet.trim();
  const normalizedSource = normalizeCopySource(sourceLabel);
  const preview = trimmedSnippet ? formatCounselCopyPreview(trimmedSnippet, normalizedSource) : null;
  const recipientLabel = targetAvailable ? `@${pickedTarget}` : "the selected Counsel";

  const send = async () => {
    if (busy || !targetAvailable || trimmedSnippet === "") {
      return;
    }
    setBusy(true);
    setError(null);
    const answer = await ask(bridge, project, {
      call: "counselCopy",
      to: pickedTarget,
      body: trimmedSnippet,
      ...(normalizedSource ? { source: normalizedSource } : {}),
    });
    setBusy(false);
    if (!answer.ok) {
      setError(answer.why);
      return;
    }
    if (answer.reply.reply !== "message") {
      setError(`the host answered ${answer.reply.reply}`);
      return;
    }
    onSent?.(answer.reply.message.id, answer.reply.message.to);
    onClose();
  };

  return (
    <Dialog labelledBy={titleId} mayClose={() => !busy} onClose={onClose}>
      <form
        className="dialog-form counsel-copy-form"
        onSubmit={(event) => {
          event.preventDefault();
          void send();
        }}
      >
        <div className="dialog-header">
          <h2 id={titleId}>Copy to Counsel</h2>
          <p className="dialog-help">
            Review and trim the excerpt below before sending an explicit copy from you.
          </p>
        </div>

        <div className="counsel-copy-target-group">
          {showTargetSelect ? (
            <>
              <label htmlFor={targetId}>
                <span>Target Counsel</span>
                <select
                  id={targetId}
                  aria-label="Target Counsel"
                  aria-invalid={!targetAvailable || undefined}
                  aria-describedby={targetWarning ? targetAlertId : undefined}
                  value={targetAvailable ? pickedTarget : ""}
                  disabled={busy}
                  autoFocus
                  onChange={(event) => {
                    setTarget(event.target.value);
                    setHadTargetPicker(true);
                    setError(null);
                  }}
                >
                  {!targetAvailable ? (
                    <option value="" disabled>
                      Select a Counsel…
                    </option>
                  ) : null}
                  {counsels.map((counsel) => (
                    <option key={counsel.name} value={counsel.name}>
                      @{counsel.name} · {memberLine(counsel)}
                    </option>
                  ))}
                </select>
              </label>
              {targetWarning ? (
                <p id={targetAlertId} className="dialog-refusal" role="alert">
                  {targetWarning}
                </p>
              ) : null}
            </>
          ) : counsels.length === 0 ? (
            <div className="counsel-copy-single-target">
              <span className="counsel-copy-field-label">Target Counsel</span>
              {targetWarning ? (
                <p id={targetAlertId} className="dialog-refusal" role="alert">
                  {targetWarning}
                </p>
              ) : null}
            </div>
          ) : (
            <div className="counsel-copy-single-target">
              <span className="counsel-copy-field-label">Target Counsel</span>
              <div className="counsel-copy-target-row">
                <span className="counsel-copy-target-badge">@{pickedTarget}</span>
                {targetMember ? <span className="counsel-copy-target-meta">{memberLine(targetMember)}</span> : null}
              </div>
            </div>
          )}
        </div>

        <label htmlFor={snippetId}>
          <span>Snippet to copy</span>
          <textarea
            id={snippetId}
            aria-label="Snippet to copy"
            aria-describedby={isolationId}
            value={snippet}
            rows={6}
            disabled={busy}
            autoFocus={!showTargetSelect && counsels.length > 0}
            onChange={(event) => {
              setSnippet(event.target.value);
              setError(null);
            }}
          />
        </label>

        <div className="counsel-copy-preview-group">
          <span className="counsel-copy-field-label">
            Exact message {recipientLabel} will receive
          </span>
          {preview ? (
            <pre className="counsel-copy-preview" aria-label="Copy preview">
              {preview}
            </pre>
          ) : (
            <p className="counsel-copy-preview-empty">Enter text above to preview the copy.</p>
          )}
        </div>

        <p id={isolationId} className="counsel-copy-isolation">
          Sends only this copy from you to {recipientLabel}. Does not grant access to other Counsel histories or drafts.
        </p>

        {error ? (
          <p className="dialog-refusal" role="alert">
            {error}
          </p>
        ) : null}

        <div className="dialog-actions">
          <button type="button" className="quiet-button" disabled={busy} onClick={onClose}>
            Cancel
          </button>
          <button type="submit" className="primary-button" disabled={busy || !targetAvailable || trimmedSnippet === ""}>
            {busy ? "Sending…" : "Send copy"}
          </button>
        </div>
      </form>
    </Dialog>
  );
}
