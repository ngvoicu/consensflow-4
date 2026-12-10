// @vitest-environment jsdom
// The inbox line under the command bar (`T-156`): every active project whose inbox waits for
// the person, by name and count, each opening that project's Inbox over that project. The
// window is drawn for real here, against a host that answers as the real one does.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { HostEvent } from "../bindings/HostEvent";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { MessageView } from "../bindings/MessageView";
import type { ProjectView } from "../bindings/ProjectView";
import type { Link, LinkState } from "../host/link";
import { App } from "./App";
import { activeInboxItems, InboxBanner } from "./InboxBanner";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

const project = (slug: string, over: Partial<ProjectView> = {}): ProjectView => ({
  slug,
  name: `${slug}.dev`,
  dir: `/${slug}`,
  description: null,
  paused: false,
  ...over,
});

const message = (id: string, over: Partial<MessageView> = {}): MessageView => ({
  id,
  from: "w1",
  fromRole: "worker",
  to: "you",
  taskId: "T-1",
  kind: "note",
  body: `body of ${id}`,
  replyTo: null,
  createdAtMs: 1,
  ...over,
});

/** A Counsel draft to the Chief, held for the person's approval. */
const draft = (id: string): MessageView => message(id, { from: "counsel", fromRole: "counsel", to: "chief", taskId: null, withheld: "pending" });

const board = (of: ProjectView, unreadForYou = 0, pendingApprovals: MessageView[] = [], change = 1): BoardView => ({
  project: of,
  members: [],
  tasks: [],
  unreadForYou,
  ...(pendingApprovals.length > 0 ? { pendingApprovals } : {}),
  change,
});

const CONNECTED: LinkState = { kind: "connected", hostVersion: "4.0.0-alpha.23", since: 1 };

// --- The helper ---------------------------------------------------------------------------------

describe("which projects the inbox line names", () => {
  it("names none while every count is 0 or omitted", () => {
    const projects = [project("p", { inboxForYou: 0 }), project("q")];
    expect(activeInboxItems(projects, null, true)).toEqual([]);
    expect(activeInboxItems(projects, board(projects[0]!), true)).toEqual([]);
  });

  it("names no paused project, whatever waits in it", () => {
    const projects = [project("p", { paused: true, inboxForYou: 3 }), project("q", { inboxForYou: 1 })];
    expect(activeInboxItems(projects, null, true)).toEqual([{ slug: "q", name: "q.dev", count: 1 }]);
    expect(activeInboxItems([projects[0]!], null, true)).toEqual([]);
  });

  it("names none while the host is not connected, or before the list is there", () => {
    expect(activeInboxItems([project("p", { inboxForYou: 2 })], null, false)).toEqual([]);
    expect(activeInboxItems(null, null, true)).toEqual([]);
  });

  it("names the project shown and the others, in the order listed", () => {
    const projects = [project("p", { inboxForYou: 1 }), project("q", { inboxForYou: 2 }), project("r")];
    expect(activeInboxItems(projects, board(projects[0]!, 1), true)).toEqual([
      { slug: "p", name: "p.dev", count: 1 },
      { slug: "q", name: "q.dev", count: 2 },
    ]);
  });

  it("counts the project whose board is loaded from that board: unread plus drafts held, up or down to 0", () => {
    const listed = project("p", { inboxForYou: 1 });
    expect(activeInboxItems([listed], board(project("p"), 2, [draft("m-9")]), true)).toEqual([{ slug: "p", name: "p.dev", count: 3 }]);
    // Read on the board: gone at once, though the list still says 1.
    expect(activeInboxItems([listed], board(project("p"), 0), true)).toEqual([]);
  });

  it("takes paused from the loaded board too: paused there goes, resumed there comes", () => {
    expect(activeInboxItems([project("p", { inboxForYou: 2 })], board(project("p", { paused: true }), 2), true)).toEqual([]);
    expect(activeInboxItems([project("p", { paused: true, inboxForYou: 2 })], board(project("p"), 2), true)).toEqual([{ slug: "p", name: "p.dev", count: 2 }]);
  });
});

// --- The line itself ----------------------------------------------------------------------------

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
});

function mount(element: React.ReactElement): HTMLElement {
  const page = document.createElement("div");
  document.body.append(page);
  root = createRoot(page);
  act(() => root?.render(element));
  return page;
}

const settle = async () => {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
};

const projectButtons = (page: ParentNode) => [...page.querySelectorAll<HTMLButtonElement>(".inbox-banner .inbox-banner-project")];
const labels = (page: ParentNode) => projectButtons(page).map((one) => one.getAttribute("aria-label"));
const bannerButton = (page: ParentNode, slug: string) => {
  const found = projectButtons(page).find((one) => one.getAttribute("aria-label")?.startsWith(`Open ${slug}.dev inbox`));
  if (!found) throw new Error(`no inbox button for ${slug}`);
  return found;
};

describe("the inbox line", () => {
  it("draws nothing when nothing waits", () => {
    const page = mount(<InboxBanner items={[]} current={null} onOpen={() => undefined} />);
    expect(page.innerHTML).toBe("");
  });

  it("draws one button per project, by name and count, the shown project marked", () => {
    const opened: string[] = [];
    const page = mount(
      <InboxBanner
        items={[
          { slug: "p", name: "p.dev", count: 1 },
          { slug: "q", name: "q.dev", count: 2 },
        ]}
        current="p"
        onOpen={(slug) => opened.push(slug)}
      />,
    );
    expect(page.querySelector("section.inbox-banner")?.getAttribute("aria-label")).toBe("Inbox waiting for you");
    expect(page.querySelector(".inbox-banner [role='status']")?.textContent).toBe("3 inbox items in 2 projects");
    expect(labels(page)).toEqual(["Open p.dev inbox (1)", "Open q.dev inbox (2)"]);
    expect(projectButtons(page).map((one) => one.textContent)).toEqual(["p.dev1", "q.dev2"]);
    expect(projectButtons(page).map((one) => one.dataset.current ?? null)).toEqual(["true", null]);
    act(() => bannerButton(page, "q").click());
    expect(opened).toEqual(["q"]);
  });
});

// --- In the window ------------------------------------------------------------------------------

type Asked = { project: string | null; call: BoardCall };

/** A host with the projects and boards the test sets; `inbox` is answered when the test says. */
function makeHost(listed: ProjectView[], boards: Record<string, BoardView>) {
  let projects = listed;
  let state: LinkState = CONNECTED;
  const asked: Asked[] = [];
  const reads: Array<{ project: string; answer: (messages: MessageView[]) => void }> = [];
  const stateListeners = new Set<() => void>();
  const eventListeners = new Set<(event: HostEvent) => void>();
  const link: Link = {
    state: () => state,
    onState: (fn) => {
      stateListeners.add(fn);
      return () => stateListeners.delete(fn);
    },
    onEvent: (fn) => {
      eventListeners.add(fn);
      return () => eventListeners.delete(fn);
    },
    request: (request: HostRequest): Promise<HostResponse> => {
      if (request.op !== "board") return Promise.resolve({ kind: "ok" });
      asked.push({ project: request.project, call: request.call });
      const call = request.call;
      if (call.call === "projectList") return Promise.resolve({ kind: "board", reply: { reply: "projects", projects } });
      if (call.call === "show") {
        const shown = request.project ? boards[request.project] : undefined;
        return Promise.resolve(shown ? { kind: "board", reply: { reply: "board", board: shown } } : { kind: "error", code: "refused", message: "no such project" });
      }
      if (call.call === "inbox") {
        const of = request.project ?? "";
        return new Promise((resolve) =>
          reads.push({ project: of, answer: (messages) => resolve({ kind: "board", reply: { reply: "inbox", messages, brief: null, standing: null, more: 0, again: false } }) }),
        );
      }
      return Promise.resolve({ kind: "ok" });
    },
  };
  return {
    link,
    asked,
    inboxAsked: () => asked.filter((one) => one.call.call === "inbox").map((one) => one.project),
    /** Answers the oldest `inbox` read still waiting. */
    answerRead: async (messages: MessageView[]) => {
      const read = reads.shift();
      if (!read) throw new Error("no inbox read waits");
      await act(async () => read.answer(messages));
      await settle();
      await settle();
    },
    setBoard: (slug: string, next: BoardView) => {
      boards[slug] = next;
    },
    setProjects: (next: ProjectView[]) => {
      projects = next;
    },
    announce: async (slug: string, change: number, listedToo: boolean) => {
      await act(async () => {
        for (const fn of eventListeners) fn({ event: "boardChanged", project: slug, change, listed: listedToo });
      });
      await settle();
      await settle();
    },
    setState: async (next: LinkState) => {
      state = next;
      await act(async () => {
        for (const fn of stateListeners) fn();
      });
      await settle();
    },
  };
}

async function mountApp(link: Link): Promise<HTMLElement> {
  const page = mount(<App link={link} />);
  await settle();
  await settle();
  return page;
}

const heading = (page: HTMLElement) => page.querySelector(".command-bar h1")?.textContent;
const inboxDialog = (page: HTMLElement) => page.querySelector<HTMLDialogElement>("dialog[aria-labelledby='inbox-title']");
const approvals = (page: HTMLElement) => [...page.querySelectorAll<HTMLElement>("dialog [data-kind='approval']")].map((one) => one.dataset.message);
const press = async (target: HTMLElement | null | undefined) => {
  if (!target) throw new Error("nothing to press");
  await act(async () => target.click());
  await settle();
  await settle();
};
const barButton = (page: HTMLElement, words: string) =>
  [...page.querySelectorAll<HTMLButtonElement>(".command-bar button")].find((one) => one.textContent?.trim().startsWith(words));
const inboxClose = (page: HTMLElement) => [...(inboxDialog(page)?.querySelectorAll<HTMLButtonElement>("button") ?? [])].find((one) => one.textContent === "Close");
const sidebarSelect = (page: HTMLElement, slug: string) => page.querySelector<HTMLButtonElement>(`.project[data-slug='${slug}'] .project-select`);

describe("the inbox line in the window", () => {
  it("is not drawn while nothing waits in an active project, and no banner track is drawn for it", async () => {
    const p = project("p", { inboxForYou: 0 });
    const q = project("q", { paused: true, inboxForYou: 4 });
    const host = makeHost([p, q], { p: board(p), q: board(q, 4) });
    const page = await mountApp(host.link);
    expect(heading(page)).toBe("p.dev");
    expect(page.querySelector(".inbox-banner")).toBeNull();
    expect(page.querySelector(".shell-banners")).toBeNull();
  });

  it("names the shown project and the others, and goes while the host is not connected", async () => {
    const p = project("p", { inboxForYou: 1 });
    const q = project("q", { inboxForYou: 2 });
    const host = makeHost([p, q], { p: board(p, 1), q: board(q, 2) });
    const page = await mountApp(host.link);
    expect(labels(page)).toEqual(["Open p.dev inbox (1)", "Open q.dev inbox (2)"]);

    // The list is kept through a drop, for the sidebar; its counts are not shown.
    await host.setState({ kind: "noHost", why: "Nothing answers on the socket.", reason: "error" });
    expect(page.querySelector(".inbox-banner")).toBeNull();
    expect(page.querySelectorAll(".project")).toHaveLength(2);
    expect(page.querySelector(".host-down")).not.toBeNull();

    await host.setState({ ...CONNECTED, since: 2 });
    expect(labels(page)).toEqual(["Open p.dev inbox (1)", "Open q.dev inbox (2)"]);
  });

  it("counts the shown project from its board: up past the list's count, and gone once read", async () => {
    const p = project("p", { inboxForYou: 1 });
    const q = project("q", { inboxForYou: 2 });
    const host = makeHost([p, q], { p: board(p, 1), q: board(q, 2) });
    const page = await mountApp(host.link);

    // A draft held for approval comes on the board: the list has yet to be asked again.
    host.setBoard("p", board(p, 1, [draft("m-9")], 2));
    await host.announce("p", 2, false);
    expect(labels(page)).toEqual(["Open p.dev inbox (2)", "Open q.dev inbox (2)"]);

    // Read and approved on the board: p goes at once, though the list still says 1.
    host.setBoard("p", board(p, 0, [], 3));
    await host.announce("p", 3, false);
    expect(labels(page)).toEqual(["Open q.dev inbox (2)"]);

    // q is paused elsewhere: the host says the list changed, and its button goes.
    host.setProjects([p, { ...q, paused: true }]);
    await host.announce("q", 4, true);
    expect(page.querySelector(".inbox-banner")).toBeNull();
  });

  it("opens the shown project's Inbox, read on that project", async () => {
    const p = project("p", { inboxForYou: 1 });
    const q = project("q", { inboxForYou: 2 });
    const host = makeHost([p, q], { p: board(p, 1), q: board(q, 2) });
    const page = await mountApp(host.link);

    await press(bannerButton(page, "p"));
    expect(host.inboxAsked()).toEqual(["p"]);
    expect(heading(page)).toBe("p.dev");
    expect(inboxDialog(page)?.textContent).toContain("Reading…");

    host.setBoard("p", board(p, 0, [], 2));
    await host.answerRead([message("m-3")]);
    expect(inboxDialog(page)?.querySelector("[data-kind='note'] .strip-number")?.textContent).toBe("m-3");
    // Read: the board is asked again and p's button goes.
    expect(labels(page)).toEqual(["Open q.dev inbox (2)"]);
  });

  it("goes to another project and keeps its Inbox open across the change, with none of the last project's drafts", async () => {
    const p = project("p", { inboxForYou: 1 });
    const q = project("q", { inboxForYou: 2 });
    const host = makeHost([p, q], { p: board(p, 0, [draft("m-1")]), q: board(q, 1, [draft("m-8")]) });
    const page = await mountApp(host.link);
    expect(heading(page)).toBe("p.dev");

    await press(bannerButton(page, "q"));
    expect(heading(page)).toBe("q.dev");
    expect(host.inboxAsked()).toEqual(["q"]);
    expect(inboxDialog(page)?.textContent).toContain("Reading…");
    expect(approvals(page)).not.toContain("m-1");
    // q's own draft shows once its board is there.
    expect(approvals(page)).toEqual(["m-8"]);

    await host.answerRead([message("m-5")]);
    expect(heading(page)).toBe("q.dev");
    expect(inboxDialog(page)?.querySelector("[data-kind='note'] .strip-number")?.textContent).toBe("m-5");
    expect(approvals(page)).toEqual(["m-8"]);
  });

  it("shows a read that comes back after the person went to another project without that project's drafts", async () => {
    const p = project("p", { inboxForYou: 1 });
    const q = project("q", { inboxForYou: 1 });
    const host = makeHost([p, q], { p: board(p, 1), q: board(q, 0, [draft("m-9")]) });
    const page = await mountApp(host.link);

    // p's Inbox opened, shut while it is read, and q shown from the sidebar.
    await press(barButton(page, "Inbox"));
    expect(host.inboxAsked()).toEqual(["p"]);
    await press(inboxClose(page));
    expect(inboxDialog(page)).toBeNull();
    await press(sidebarSelect(page, "q"));
    expect(heading(page)).toBe("q.dev");

    // What p's read marked read is shown, as p's: q's draft is not p's to approve.
    await host.answerRead([message("m-3")]);
    expect(inboxDialog(page)?.querySelector("[data-kind='note'] .strip-number")?.textContent).toBe("m-3");
    expect(approvals(page)).toEqual([]);
  });

  it("follows a read still under way of another project: the window goes to that project, and nothing is read twice", async () => {
    const p = project("p", { inboxForYou: 1 });
    const q = project("q", { inboxForYou: 2 });
    const r = project("r");
    const host = makeHost([p, q, r], { p: board(p, 1), q: board(q, 2), r: board(r) });
    const page = await mountApp(host.link);

    await press(barButton(page, "Inbox"));
    await press(inboxClose(page));
    await press(sidebarSelect(page, "r"));
    expect(heading(page)).toBe("r.dev");

    await press(bannerButton(page, "q"));
    expect(host.inboxAsked()).toEqual(["p"]);
    expect(heading(page)).toBe("p.dev");
    expect(inboxDialog(page)?.textContent).toContain("Reading…");

    await host.answerRead([message("m-3")]);
    expect(heading(page)).toBe("p.dev");
    expect(inboxDialog(page)?.querySelector("[data-kind='note'] .strip-number")?.textContent).toBe("m-3");
  });
});
