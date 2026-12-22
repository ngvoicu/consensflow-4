import { type ReactNode, useEffect, useState } from "react";
import type { NoticeActionKind, StartupNotice } from "../host/notices";
import { errorText } from "../host/updates";

export type NoticeActionHandler = (id: string, kind: Exclude<NoticeActionKind, "copyCommand">) => Promise<void>;

export function NoticesBanner({ items, onAction }: { items: StartupNotice[]; onAction: NoticeActionHandler }) {
  return items.map((notice) => (
    <div key={notice.id} className="notice-banner" role="status" data-tone={notice.tone}>
      <NoticeContent notice={notice} onAction={onAction} />
    </div>
  ));
}

/** Banners and dialog entries use the same controls. Each notice has its own pending action. */
export function NoticeContent({ notice, onAction }: { notice: StartupNotice; onAction: NoticeActionHandler }) {
  const [pending, setPending] = useState(false);
  const [copied, setCopied] = useState(false);
  const [failure, setFailure] = useState<ReactNode>(null);
  const disabled = pending || notice.busy;
  const error = failure ?? notice.error;

  useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => setCopied(false), 2000);
    return () => window.clearTimeout(timer);
  }, [copied]);

  const run = async (kind: NoticeActionKind) => {
    setPending(true);
    setFailure(null);
    setCopied(false);
    try {
      if (kind === "copyCommand") {
        if (!notice.commandHint) {
          setFailure("No command is available to copy.");
          return;
        }
        await navigator.clipboard.writeText(notice.commandHint);
        setCopied(true);
      } else {
        await onAction(notice.id, kind);
      }
    } catch (err) {
      setFailure(
        kind === "copyCommand" ? (
          <>
            Could not copy to the clipboard. Select the command to copy it manually.{" "}
            <code className="notice-command">{notice.commandHint}</code>
          </>
        ) : errorText(err),
      );
    } finally {
      setPending(false);
    }
  };

  return (
    <>
      <span className="banner-text">
        <strong>{notice.title}</strong>
        <span className="banner-detail">{notice.detail}</span>
        {notice.statusText ? <span className="notice-status">{notice.statusText}</span> : null}
        {error ? (
          <span className="banner-error" role="alert">
            {error}
          </span>
        ) : null}
      </span>
      {notice.actions.length > 0 ? (
        <span className="banner-actions" role="group" aria-label={notice.title}>
          {notice.actions.map(({ kind, label, primary }) => (
            <button
              key={kind}
              type="button"
              className={primary ? "primary-button" : "quiet-button"}
              title={kind === "copyCommand" ? notice.commandHint ?? undefined : undefined}
              disabled={disabled}
              onClick={() => void run(kind)}
            >
              {kind === "copyCommand" && copied ? "Copied" : label}
            </button>
          ))}
        </span>
      ) : null}
    </>
  );
}
