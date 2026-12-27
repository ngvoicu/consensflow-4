// The line under the command bar that says the person's inbox waits in a project that is not closed
// (`T-156`): one button per project, by its name and count, opening that project's Inbox.
// It stacks with the host's line and the updates' in `.shell-banners`, and goes by itself
// once nothing waits.

import type { BoardView } from "../bindings/BoardView";
import type { ProjectView } from "../bindings/ProjectView";
import { projectGroup, projectSaid } from "./projectForms";

/** A project whose inbox waits for the person. */
export interface InboxItem {
  slug: string;
  name: string;
  /** Unread board messages for the person plus Counsel drafts held for approval. */
  count: number;
}

/**
 * The projects whose inbox waits for the person, in the order listed: the active ones, and the
 * paused ones, whose routines still run and report. None that is closed or archived, and with
 * `canRoutines` false none that is paused either: such a host runs no routines, and does not say
 * which it closed. The project whose board is loaded is counted from that board, as the top bar's
 * Inbox is, so reading, approving, closing or resuming shows here at once; the others from the
 * list. None while the host is not connected: the list kept through a drop is no longer the host's.
 */
export function inboxItemsOf(projects: readonly ProjectView[] | null, board: BoardView | null, connected: boolean, canRoutines: boolean): InboxItem[] {
  if (!connected || !projects) {
    return [];
  }
  return projects.flatMap((one): InboxItem[] => {
    const live = board !== null && board.project.slug === one.slug ? board : null;
    const view = live ? live.project : one;
    const group = projectGroup(view, canRoutines);
    const count = live ? live.unreadForYou + (live.pendingApprovals ?? []).length : (one.inboxForYou ?? 0);
    return (group === "active" || group === "paused") && count > 0 ? [{ slug: one.slug, name: projectSaid(projects, view), count }] : [];
  });
}

export function InboxBanner({ items, current, canThreads = false, onOpen }: {
  items: readonly InboxItem[];
  current: string | null;
  canThreads?: boolean;
  onOpen: (slug: string) => void;
}) {
  if (items.length === 0) {
    return null;
  }
  const total = items.reduce((sum, one) => sum + one.count, 0);
  return (
    <section className="inbox-banner" aria-label="Inbox waiting for you">
      <span className="inbox-banner-text">
        <strong>Waiting for you</strong>
        <span className="inbox-banner-detail" role="status">
          {total === 1 ? "1 inbox item" : `${total} inbox items`}
          {items.length > 1 ? ` in ${items.length} ${canThreads ? "threads" : "projects"}` : ""}
        </span>
      </span>
      <span className="inbox-banner-projects">
        {items.map((one) => (
          <button
            key={one.slug}
            type="button"
            className="inbox-banner-project"
            data-current={one.slug === current ? "true" : undefined}
            aria-label={`Open ${one.name} inbox (${one.count})`}
            title={`Open the Inbox of ${one.name}`}
            onClick={() => onOpen(one.slug)}
          >
            <span className="inbox-banner-name">{one.name}</span>
            <span className="inbox-banner-count" aria-hidden="true">
              {one.count}
            </span>
          </button>
        ))}
      </span>
    </section>
  );
}
