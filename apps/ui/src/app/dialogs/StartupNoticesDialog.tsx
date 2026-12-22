import type { StartupNotice } from "../../host/notices";
import { type NoticeActionHandler, NoticeContent } from "../NoticesBanner";
import { Dialog } from "../parts";

export function StartupNoticesDialog({
  items,
  onAction,
  onClose,
}: {
  items: StartupNotice[];
  onAction: NoticeActionHandler;
  onClose: () => void;
}) {
  return (
    <Dialog labelledBy="startup-notices-title" kind="settings" onClose={onClose}>
      <div className="dialog-form">
        <h2 id="startup-notices-title">Startup notices</h2>
        {items.map((notice) => (
          <section key={notice.id} className="project-section notice-panel" data-tone={notice.tone} aria-label={notice.title} aria-live="polite">
            <NoticeContent notice={notice} onAction={onAction} />
          </section>
        ))}
        <div className="dialog-actions">
          <button type="button" className="quiet-button" onClick={onClose}>
            Close
          </button>
        </div>
      </div>
    </Dialog>
  );
}
