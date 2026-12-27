// @vitest-environment jsdom
// The inbox line under the command bar (`T-156`): every project that is not closed whose inbox waits for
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
import { InboxBanner, inboxItemsOf } from "./InboxBanner";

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
  defaultTeamDiffering: [],
  ...(pendingApprovals.length > 0 ? { pendingApprovals } : {}),
  change,
});

const CONNECTED: LinkState = { kind: "connected", hostVersion: "4.0.0-alpha.23", since: 1 };
const connectedWith = (...capabilities: string[]): Extract<LinkState, { kind: "connected" }> => ({
  ...CONNECTED,
  host: { hostId: "h1", bootId: "b1", os: "macos", arch: "aarch64", hostname: "mac", homeDir: "/Users/demo", pathSep: "/", capabilities },
});

// --- The helper ---------------------------------------------------------------------------------

describe("which projects the inbox line names", () => {
  it("names none while every count is 0 or omitted", () => {
    const projects = [project("p", { inboxForYou: 0 }), project("q")];
    expect(inboxItemsOf(projects, null, true, false)).toEqual([]);
    expect(inboxItemsOf(projects, board(projects[0]!), true, false)).toEqual([]);
  });

  it("names no paused project on a host without routines, whatever waits in it", () => {
    const projects = [project("p", { paused: true, inboxForYou: 3 }), project("q", { inboxForYou: 1 })];
    expect(inboxItemsOf(projects, null, true, false)).toEqual([{ slug: "q", name: "q.dev", count: 1 }]);
    expect(inboxItemsOf([projects[0]!], null, true, false)).toEqual([]);
  });

  it("names a paused project on a host that keeps routines, and none that is closed or archived", () => {
    const waits = { paused: true, inboxForYou: 2 };
    const projects = [project("rests", waits), project("shut", { ...waits, closed: true }), project("old", { ...waits, closed: true, archived: true }), project("live", { inboxForYou: 1 })];
    expect(inboxItemsOf(projects, null, true, true).map((one) => one.slug)).toEqual(["rests", "live"]);
    expect(inboxItemsOf(projects, null, true, false).map((one) => one.slug)).toEqual(["live"]);
    // Closed on its board already, though not yet in the list: gone at once.
    expect(inboxItemsOf([projects[0]!], board(projects[0]!, 2), true, true)).toEqual([{ slug: "rests", name: "rests.dev", count: 2 }]);
    expect(inboxItemsOf([projects[0]!], board(project("rests", { paused: true, closed: true }), 2), true, true)).toEqual([]);
  });

  it("names none while the host is not connected, or before the list is there", () => {
    expect(inboxItemsOf([project("p", { inboxForYou: 2 })], null, false, false)).toEqual([]);
    expect(inboxItemsOf(null, null, true, false)).toEqual([]);
  });

  it("names the project shown and the others, in the order listed", () => {
    const projects = [project("p", { inboxForYou: 1 }), project("q", { inboxForYou: 2 }), project("r")];
    expect(inboxItemsOf(projects, board(projects[0]!, 1), true, false)).toEqual([
      { slug: "p", name: "p.dev", count: 1 },
      { slug: "q", name: "q.dev", count: 2 },
    ]);
  });

  it("counts the project whose board is loaded from that board: unread plus drafts held, up or down to 0", () => {
    const listed = project("p", { inboxForYou: 1 });
    expect(inboxItemsOf([listed], board(project("p"), 2, [draft("m-9")]), true, false)).toEqual([{ slug: "p", name: "p.dev", count: 3 }]);
    // Read on the board: gone at once, though the list still says 1.
    expect(inboxItemsOf([listed], board(project("p"), 0), true, false)).toEqual([]);
  });

  it("takes paused from the loaded board too: paused there goes, resumed there comes", () => {
    expect(inboxItemsOf([project("p", { inboxForYou: 2 })], board(project("p", { paused: true }), 2), true, false)).toEqual([]);
    expect(inboxItemsOf([project("p", { paused: true, inboxForYou: 2 })], board(project("p"), 2), true, false)).toEqual([{ slug: "p", name: "p.dev", count: 2 }]);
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

/** A host with the projects and boards the test sets. The test completes reads and decisions. */
function makeHost(listed: ProjectView[], boards: Record<string, BoardView>, initial: LinkState = connectedWith("question-dismiss")) {
  let projects = listed;
  let state = initial;
  const asked: Asked[] = [];
  const reads: Array<{ project: string; answer: (messages: MessageView[]) => void }> = [];
  const actions: Array<(response: HostResponse) => void> = [];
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
      if (call.call === "questionDismiss" || call.call === "answer" || call.call === "messageApprove" || call.call === "messageDecline") {
        return new Promise((resolve) => actions.push(resolve));
      }
      return Promise.resolve({ kind: "ok" });
    },
  };
  return {
    link,
    asked,
    inboxAsked: () => asked.filter((one) => one.call.call === "inbox").map((one) => one.project),
    finishAction: async (response: HostResponse) => {
      const finish = actions.shift();
      if (!finish) throw new Error("no action waits");
      await act(async () => finish(response));
      await settle();
    },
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
    setState: async (next: LinkState, beforeNotify?: () => void) => {
      state = next;
      await act(async () => {
        beforeNotify?.();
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

const answerField = (page: HTMLElement, id: string) => page.querySelector<HTMLInputElement>(`dialog input[aria-label="Your answer to ${id}"]`)!;
const dismiss = (page: HTMLElement, id: string) => page.querySelector<HTMLButtonElement>(`dialog button[aria-label="Dismiss question ${id}"]`)!;
const typeDraft = (input: HTMLInputElement | HTMLTextAreaElement, text: string) => {
  act(() => {
    const prototype = input instanceof HTMLInputElement ? HTMLInputElement.prototype : HTMLTextAreaElement.prototype;
    Object.getOwnPropertyDescriptor(prototype, "value")?.set?.call(input, text);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
};
const dismissed = (question: MessageView): HostResponse => ({ kind: "board", reply: { reply: "message", message: { ...question, readAtMs: 2 } } });

describe("reviewing Counsel drafts on the Board and in the Inbox", () => {
  const pending = (revision: number, body = `Read this first.\nVersion ${revision}.`) => ({ ...draft("m-8"), body, revision });
  const sent = (version: MessageView): HostResponse => {
    const { withheld: _, ...message } = version;
    return { kind: "board", reply: { reply: "message", message } };
  };
  const p = project("p", { inboxForYou: 1 });
  const connected = connectedWith("question-dismiss", "message-revise");
  const editor = (page: HTMLElement, where: "Board" | "Inbox") => {
    const row = page.querySelector<HTMLElement>(`${where === "Board" ? ".foryou" : "dialog"} .strip[data-message="m-8"]`)!;
    return {
      row,
      approve: row.querySelector<HTMLButtonElement>(".primary-button")!,
      edit: row.querySelector<HTMLButtonElement>(".quiet-button")!,
      decline: row.querySelector<HTMLButtonElement>(".danger-button")!,
      text: () => row.querySelector<HTMLTextAreaElement>("textarea")!,
      choices: () => [...row.querySelectorAll<HTMLInputElement>(".approval-review input")],
    };
  };
  async function openBoth() {
    const host = makeHost([p], { p: board(p, 0, [pending(0)]) }, connected);
    const page = await mountApp(host.link);
    await press(barButton(page, "Inbox"));
    await host.answerRead([]);
    const revise = async (version: MessageView) => {
      const change = version.revision! + 1;
      host.setBoard("p", board(p, 0, [version], change));
      await host.announce("p", change, false);
    };
    const decisions = () => host.asked.filter(({ call }) => call.call === "messageApprove" || call.call === "messageDecline");
    return { host, page, revise, decisions, inbox: editor(page, "Inbox"), strip: editor(page, "Board") };
  }

  it("refreshes the same clean, focused editor and requires review before one decision for both views", async () => {
    const { host, page, revise, decisions, inbox, strip } = await openBoth();
    await press(inbox.edit);
    const text = inbox.text();
    text.focus();
    typeDraft(text, "Temporary");
    typeDraft(text, pending(0).body);
    await revise(pending(1));
    expect(document.activeElement).toBe(text);
    expect(inbox.text()).toBe(text);
    for (const view of [strip, inbox]) {
      expect(view.row.isConnected).toBe(true);
      expect(view.text().value).toBe(pending(1).body);
      expect(view.row.textContent).toContain("@counsel revised this draft");
      expect(view.approve.disabled).toBe(true);
      await press(view.approve);
    }
    expect(page.querySelector(".foryou-status")?.textContent).toBe("1 waiting");
    expect(approvals(page)).toEqual(["m-8"]);
    expect(barButton(page, "Inbox")?.textContent).toBe("Inbox (1)");
    expect(labels(page)).toEqual(["Open p.dev inbox (1)"]);
    await press(inbox.choices()[0]);
    expect(decisions()).toEqual([]);
    act(() => {
      inbox.approve.click();
      strip.approve.click();
      strip.decline.click();
    });
    expect(strip.text().readOnly).toBe(true);
    expect(inbox.decline.disabled).toBe(true);
    expect(decisions()).toEqual([{ project: "p", call: { call: "messageApprove", message_id: "m-8", reviewed: 1 } }]);
    host.setBoard("p", board(p, 0, [], 3));
    await host.finishAction(sent(pending(1)));
    expect(page.querySelectorAll("[data-kind=approval]")).toHaveLength(0);
    expect(page.querySelector(".foryou-status")?.textContent).toBe("Nothing waiting");
    expect(page.querySelector(".status-text")?.textContent).toBe("Approved and sent m-8 to @chief.");
    expect(labels(page)).toEqual([]);
    expect(host.inboxAsked()).toEqual(["p"]);
    expect(decisions()).toHaveLength(1);
  });

  it.each(["edit", "revision"])("preserves both texts through repeated revisions until the person sends their chosen %s", async (use) => {
    const { host, page, revise, decisions, inbox, strip } = await openBoth();
    const owner = "My first line.\nKeep this.";
    await press(inbox.edit);
    const input = inbox.text();
    input.focus();
    typeDraft(input, owner);
    // Even a revision matching the person's edit must not erase it on the next change.
    await revise(pending(1, owner));
    await press(inbox.choices()[1]);
    await revise(pending(2));
    expect(input).toBe(inbox.text());
    for (const view of [strip, inbox]) {
      expect(view.text().value).toBe(owner);
      expect(view.row.querySelector(".approval-body")?.textContent).toContain(pending(2).body);
      expect(view.choices().map((one) => one.checked)).toEqual([false, false]);
      expect(view.approve.disabled).toBe(true);
    }
    await press(inbox.choices()[0]);
    typeDraft(input, "   ");
    expect(inbox.choices()[1]?.disabled).toBe(true);
    expect(inbox.approve.disabled).toBe(true);
    typeDraft(input, owner);
    await press(inboxClose(page));
    expect(strip.text().value).toBe(owner);
    await press(strip.choices()[0]);
    await press(strip.choices()[1]);
    if (use === "revision") await press(strip.choices()[0]);
    expect(strip.text().value).toBe(owner);
    expect(decisions()).toEqual([]);
    await press(strip.approve);
    expect(decisions()).toEqual([{
      project: "p",
      call: { call: "messageApprove", message_id: "m-8", reviewed: 2, ...(use === "edit" ? { body: owner } : {}) },
    }]);
    host.setBoard("p", board(p, 0, [], 4));
    await host.finishAction(sent(pending(2, use === "edit" ? owner : pending(2).body)));
    expect(strip.row.isConnected).toBe(false);
    expect(decisions()).toHaveLength(1);
  });

  const renames = [
    { role: "Counsel", from: "advisor", to: "chief" },
    { role: "Chief", from: "counsel", to: "coordinator" },
  ];

  it.each(renames)("keeps an unsent edit on a $role rename without a revision", async ({ from, to }) => {
    const { host, decisions, inbox, strip } = await openBoth();
    await press(inbox.edit);
    const input = inbox.text();
    input.focus();
    typeDraft(input, "Still writing");
    host.setBoard("p", board(p, 0, [{ ...pending(0), from, to }], 2));
    await host.announce("p", 2, false);
    for (const view of [strip, inbox]) {
      expect(view.row.querySelector(".strip-title")?.textContent).toContain(`@${from} → @${to}`);
      expect(view.text()?.value).toBe("Still writing");
      expect(view.choices()).toHaveLength(0);
      expect(view.approve.disabled).toBe(false);
    }
    expect(document.activeElement).toBe(input);
    expect(decisions()).toEqual([]);
  });

  it.each(renames)("keeps the pending approval through a $role rename and a revision until a late refusal", async ({ from, to }) => {
    const { host, page, decisions, inbox, strip } = await openBoth();
    const body = "Keep my edit";
    await press(inbox.edit);
    typeDraft(inbox.text(), body);
    await press(inbox.approve);
    const revised = { ...pending(1), from, to };
    host.setBoard("p", board(p, 0, [revised], 3));
    await host.announce("p", 3, false);
    for (const view of [strip, inbox]) {
      expect(view.row.querySelector(".strip-title")?.textContent).toContain(`@${from} → @${to}`);
      expect(view.approve.textContent).toBe("Sending…");
      expect(view.approve.disabled).toBe(true);
      expect(view.decline.disabled).toBe(true);
      expect(view.edit.disabled).toBe(true);
      expect(view.text().readOnly).toBe(true);
      expect(view.text().value).toBe(body);
    }
    const refusal = "The draft changed. Nothing was sent.";
    await host.finishAction({ kind: "error", code: "refused", message: refusal });
    for (const view of [strip, inbox]) {
      expect(view.row.querySelector("[role=alert]")?.textContent).toBe(refusal);
      expect(view.row.textContent).toContain(`@${from} revised this draft`);
      expect(view.row.textContent).toContain(revised.body);
      expect(view.text().value).toBe(body);
      expect(view.choices().map((one) => one.checked)).toEqual([false, false]);
      expect(view.approve.disabled).toBe(true);
      await press(view.approve);
    }
    expect(decisions()).toEqual([{ project: "p", call: { call: "messageApprove", message_id: "m-8", reviewed: 0, body } }]);
    await press(inbox.choices()[1]);
    // Renaming the other participant leaves the refusal and the choice for revision 1 in place.
    const renamed = { ...revised, from: "advisor", to: "coordinator" };
    host.setBoard("p", board(p, 0, [renamed], 4));
    await host.announce("p", 4, false);
    for (const view of [strip, inbox]) {
      expect(view.choices()[1]?.checked).toBe(true);
      expect(view.row.querySelector("[role=alert]")?.textContent).toBe(refusal);
    }
    await press(inbox.approve);
    expect(decisions()).toHaveLength(2);
    expect(decisions()[1]?.call).toEqual({ call: "messageApprove", message_id: "m-8", reviewed: 1, body });
    host.setBoard("p", board(p, 0, [], 5));
    await host.finishAction(sent({ ...renamed, body }));
    expect(page.querySelectorAll("[data-kind=approval]")).toHaveLength(0);
    expect(host.inboxAsked()).toEqual(["p"]);
  });

  it("names the renamed Chief on confirmation even if the approval reply beats the board update", async () => {
    const { host, page, inbox } = await openBoth();
    await press(inbox.approve);
    host.setBoard("p", board(p, 0, [], 3));
    await host.finishAction(sent({ ...pending(0), to: "coordinator" }));
    expect(page.querySelector(".status-text")?.textContent).toBe("Approved and sent m-8 to @coordinator.");
  });

  it("binds the press to revision zero, refreshes on refusal and never retries after an in-flight revision", async () => {
    const { host, page, decisions, inbox, strip } = await openBoth();
    // Same first line as the chief_centric CLI case. The whole draft is reviewed.
    const first = pending(1, "Draft for chief, revised.\nSecond line A.");
    const second = pending(2, "Draft for chief, revised.\nSecond line B.");
    await press(inbox.edit);
    typeDraft(inbox.text(), "My draft");
    // The host committed a revision before the press, but its event hasn't reached the window.
    host.setBoard("p", board(p, 0, [first], 2));
    await press(inbox.approve);
    expect(decisions()).toEqual([{ project: "p", call: { call: "messageApprove", message_id: "m-8", reviewed: 0, body: "My draft" } }]);
    const refusal = { kind: "error", code: "refused", message: "REV-CHANGED" } as const;
    await host.finishAction(refusal);
    expect(inbox.row.querySelector("[role=alert]")?.textContent).toBe(refusal.message);
    expect(strip.row.textContent).toContain(first.body);
    expect(inbox.row.textContent).toContain(first.body);
    expect(strip.text().value).toBe("My draft");
    expect(inbox.approve.disabled).toBe(true);
    expect(decisions()).toHaveLength(1);
    await press(inbox.choices()[0]);
    // Only the second line changes between review and approval. The event arrives
    // with the approval already in flight, so it must still name revision one.
    host.setBoard("p", board(p, 0, [second], 3));
    await press(inbox.approve);
    await host.announce("p", 3, false);
    expect(strip.approve.disabled).toBe(true);
    expect(inbox.decline.disabled).toBe(true);
    expect(decisions()[1]?.call).toEqual({ call: "messageApprove", message_id: "m-8", reviewed: 1 });
    await host.finishAction(refusal);
    expect(inbox.text().value).toBe("My draft");
    expect(inbox.row.textContent).toContain(second.body);
    expect(strip.row.textContent).toContain(second.body);
    expect(inbox.choices().some((one) => one.checked)).toBe(false);
    expect(inbox.approve.disabled).toBe(true);
    expect(decisions()).toHaveLength(2);
    expect(page.querySelector(".status-text")).toBeNull();
    await press(inbox.choices()[1]);
    await press(inbox.approve);
    expect(decisions()[2]?.call).toEqual({ call: "messageApprove", message_id: "m-8", reviewed: 2, body: "My draft" });
    host.setBoard("p", board(p, 0, [], 4));
    await host.finishAction(sent(pending(2, "My draft")));
    expect(approvals(page)).toEqual([]);
    expect(host.inboxAsked()).toEqual(["p"]);
  });

  it("requires another review on uncertain delivery even with the same revision, keeping edits and never dropping reviewed", async () => {
    const { host, page, decisions, inbox, strip } = await openBoth();
    await press(inbox.edit);
    typeDraft(inbox.text(), "Edited second line.");
    await press(inbox.approve);
    const before = host.asked.length;
    await host.finishAction({ kind: "error", code: "io", message: "E-42" });
    expect(host.asked.slice(before)).toEqual([{ project: "p", call: { call: "show" } }]);
    for (const view of [inbox, strip]) {
      expect(view.row.textContent).not.toContain("revised this draft");
      expect(view.row.textContent).toContain(pending(0).body);
      expect(view.text().value).toBe("Edited second line.");
      expect(view.choices().map((one) => one.checked)).toEqual([false, false]);
      expect(view.approve.disabled).toBe(true);
      await press(view.approve);
    }
    expect(decisions()).toHaveLength(1);
    await press(inbox.choices()[1]);
    await press(inbox.approve);
    expect(decisions().map(({ call }) => call)).toEqual([
      { call: "messageApprove", message_id: "m-8", reviewed: 0, body: "Edited second line." },
      { call: "messageApprove", message_id: "m-8", reviewed: 0, body: "Edited second line." },
    ]);
    // An ambiguous reply followed by a board without the draft must not resubmit it.
    host.setBoard("p", board(p, 0, [], 2));
    await host.finishAction({ kind: "ok" });
    expect(approvals(page)).toEqual([]);
    expect(strip.row.isConnected).toBe(false);
    expect(page.querySelector(".status-text")).toBeNull();
    expect(decisions()).toHaveLength(2);
  });

  it("never downgrades a versioned approval to a bare ID when the refreshed response lacks a revision", async () => {
    const { host, decisions, inbox, strip } = await openBoth();
    await press(inbox.approve);
    host.setBoard("p", board(p, 0, [draft("m-8")], 2));
    await host.finishAction({ kind: "error", code: "refused", message: "E-43" });
    expect(strip.approve.disabled).toBe(true);
    expect(inbox.approve.disabled).toBe(true);
    await press(inbox.approve);
    expect(decisions()).toEqual([{ project: "p", call: { call: "messageApprove", message_id: "m-8", reviewed: 0 } }]);
    host.setBoard("p", board(p, 0, [pending(1)], 3));
    await press(inbox.row.querySelector(".problem button"));
    expect(inbox.row.textContent).toContain(pending(1).body);
    expect(inbox.approve.disabled).toBe(true);
    expect(decisions()).toHaveLength(1);
  });

  it("guards a live disconnect, keeps edits on reconnect, and lets the person decline without approving", async () => {
    const { host, page, decisions, inbox, strip } = await openBoth();
    await press(inbox.edit);
    typeDraft(inbox.text(), "Still deciding");
    await host.setState({ kind: "noHost", why: "Offline", reason: "error" }, () => inbox.approve.click());
    expect(strip.approve.disabled).toBe(true);
    expect(inbox.decline.disabled).toBe(true);
    host.setBoard("p", board(p, 0, [pending(2)], 3));
    await host.setState({ ...connected, since: 2 });
    expect(inbox.text().value).toBe("Still deciding");
    expect(strip.row.textContent).toContain(pending(2).body);
    expect(inbox.approve.disabled).toBe(true);
    expect(decisions()).toEqual([]);
    await press(inbox.decline);
    expect(decisions()).toEqual([{ project: "p", call: { call: "messageDecline", message_id: "m-8" } }]);
    host.setBoard("p", board(p, 0, [], 4));
    await host.finishAction({ kind: "board", reply: { reply: "message", message: { ...pending(2), withheld: "declined" } } });
    expect(page.querySelector(".status-text")?.textContent).toBe("Declined m-8 to @chief.");
  });

  it("uses the original approval call on an older host and keeps the editor on a failed decision", async () => {
    const original = draft("m-8");
    const host = makeHost([p], { p: board(p, 0, [original]) }, CONNECTED);
    const page = await mountApp(host.link);
    const strip = editor(page, "Board");
    await press(strip.edit);
    await press(strip.approve);
    expect(host.asked.at(-1)).toEqual({ project: "p", call: { call: "messageApprove", message_id: "m-8" } });
    await host.finishAction({ kind: "error", code: "io", message: "Could not confirm the approval." });
    expect(strip.text().value).toBe(original.body);
    expect(strip.row.querySelector("[role=alert]")?.textContent).toBe("Could not confirm the approval.");
    expect(host.asked.filter(({ call }) => call.call === "messageApprove")).toHaveLength(1);
    expect(strip.approve.disabled).toBe(true);
    typeDraft(strip.text(), "My edit");
    await press(strip.choices()[1]);
    await press(strip.approve);
    expect(host.asked.at(-1)).toEqual({ project: "p", call: { call: "messageApprove", message_id: "m-8", body: "My edit" } });
    host.setBoard("p", board(p));
    await host.finishAction(sent({ ...original, body: "My edit" }));
    expect(strip.row.isConnected).toBe(false);
  });

  it("keeps local edits on a return to the project but never reuses them on another host", async () => {
    const q = project("q");
    const host = makeHost([p, q], { p: board(p, 0, [pending(0)]), q: board(q) }, connected);
    const page = await mountApp(host.link);
    const original = editor(page, "Board");
    await press(original.edit);
    typeDraft(original.text(), "Local only");
    await press(sidebarSelect(page, "q"));
    host.setBoard("p", board(p, 0, [pending(1)], 2));
    await press(sidebarSelect(page, "p"));
    const returned = editor(page, "Board");
    expect(returned.text().value).toBe("Local only");
    expect(returned.row.textContent).toContain(pending(1).body);
    await press(returned.choices()[1]);
    expect(returned.approve.disabled).toBe(false);
    host.setBoard("p", board(p, 0, [pending(1, "Another host")]));
    const replacement = { ...connected, host: { ...connected.host!, hostId: "h2" } };
    await host.setState(replacement, () => returned.approve.click());
    expect(host.asked.filter(({ call }) => call.call === "messageApprove")).toEqual([]);
    const current = editor(page, "Board");
    expect(current.row.textContent).toContain("Another host");
    expect(current.text()).toBeNull();
    await press(current.edit);
    expect(current.text().value).toBe("Another host");
  });

  it("isolates matching IDs across project switches and a delayed result", async () => {
    const q = project("q", { inboxForYou: 1 });
    const host = makeHost([p, q], { p: board(p, 0, [pending(1)]), q: board(q, 0, [pending(1, "Other project")]) }, connected);
    const page = await mountApp(host.link);
    const strip = editor(page, "Board");
    await press(strip.edit);
    typeDraft(strip.text(), "For p");
    await press(strip.approve);
    await press(sidebarSelect(page, "q"));
    const other = editor(page, "Board");
    expect(other.row.textContent).toContain("Other project");
    expect(other.text()).toBeNull();
    await press(other.edit);
    typeDraft(other.text(), "For q");
    const before = host.asked.length;
    await host.finishAction(sent(pending(1, "For p")));
    expect(host.asked.slice(before)).toEqual([]);
    expect(other.text().value).toBe("For q");
    expect(page.querySelector(".status-text")).toBeNull();
    await press(other.approve);
    expect(host.asked.at(-1)).toEqual({ project: "q", call: { call: "messageApprove", message_id: "m-8", reviewed: 1, body: "For q" } });
    host.setBoard("q", board(q));
    await host.finishAction(sent(pending(1, "For q")));
  });
});

describe("open questions in the personal Inbox", () => {
  it.each([
    { name: "an older host", initial: connectedWith("global-rules", "question-dismiss-v2", "questionDismiss") },
    { name: "a host without identity information", initial: CONNECTED },
  ])("keeps Answer and Close without offering dismissal on $name", async ({ initial }) => {
    const p = project("p", { inboxForYou: 1 });
    const host = makeHost([p], { p: board(p, 1) }, initial);
    const page = await mountApp(host.link);
    await press(bannerButton(page, "p"));
    await host.answerRead([message("m-1", { kind: "question" })]);
    const dialog = inboxDialog(page)!;
    expect(dialog.textContent).not.toMatch(/dismiss/i);
    expect([...dialog.querySelectorAll("button")].map((button) => button.textContent)).toEqual(["Answer", "Close"]);
    const before = host.asked.length;
    const field = answerField(page, "m-1");
    typeDraft(field, "Green");
    act(() => field.form?.requestSubmit());
    expect(host.asked.slice(before)).toEqual([{ project: "p", call: { call: "answer", message_id: "m-1", body: "Green" } }]);
    await host.finishAction({ kind: "board", reply: { reply: "message", message: message("m-2", { kind: "answer", replyTo: "m-1" }) } });
    await press(inboxClose(page));
    expect(inboxDialog(page)).toBeNull();
    expect(host.asked.some(({ call }) => call.call === "questionDismiss")).toBe(false);
  });

  it("clears the draft and refuses even a last-moment Answer when another host reuses the slug and question ID", async () => {
    const p = project("p", { inboxForYou: 1 });
    const host = makeHost([p], { p: board(p, 1) });
    const page = await mountApp(host.link);
    await press(bannerButton(page, "p"));
    await host.answerRead([message("m-1", { kind: "question", body: "First host" })]);
    const input = answerField(page, "m-1");
    typeDraft(input, "Private draft");
    const other = connectedWith("question-dismiss");
    other.host!.hostId = "other";
    await host.setState(other, () => input.form?.requestSubmit());
    expect(inboxDialog(page)).toBeNull();
    expect(host.asked.some(({ call }) => call.call === "answer")).toBe(false);
    await press(bannerButton(page, "p"));
    await host.answerRead([message("m-1", { kind: "question", body: "Second host" })]);
    expect(answerField(page, "m-1").value).toBe("");
    expect(inboxDialog(page)?.textContent).toContain("Second host");
  });

  it("ignores an earlier session's late nonempty read while opening another Inbox", async () => {
    const p = project("p", { inboxForYou: 1 });
    const host = makeHost([p], { p: board(p, 1) });
    const page = await mountApp(host.link);
    await press(bannerButton(page, "p"));
    const other = connectedWith();
    other.host!.hostId = "other";
    await host.setState(other);
    expect(inboxDialog(page)).toBeNull();
    await press(bannerButton(page, "p"));
    expect(host.inboxAsked()).toEqual(["p", "p"]);
    const before = host.asked.length;
    await host.answerRead([message("m-1", { body: "Private note" })]);
    expect(host.asked).toHaveLength(before);
    expect(inboxDialog(page)?.textContent).toContain("Reading…");
    expect(page.textContent).not.toContain("Private note");
    await host.answerRead([message("m-2")]);
    expect(inboxDialog(page)?.textContent).toContain("body of m-2");
  });

  it("rechecks the live capability at the press and keeps the draft across capability loss and a disconnect", async () => {
    const p = project("p", { inboxForYou: 1 });
    const host = makeHost([p], { p: board(p, 1) });
    const page = await mountApp(host.link);
    await press(bannerButton(page, "p"));
    await host.answerRead([message("m-1", { kind: "question" })]);
    typeDraft(answerField(page, "m-1"), "Not sent");
    const stale = dismiss(page, "m-1");
    // The host changed just before React had a chance to remove the old button.
    await host.setState(connectedWith("global-rules"), () => stale.click());
    expect(inboxDialog(page)?.textContent).not.toMatch(/dismiss/i);
    expect(answerField(page, "m-1").value).toBe("Not sent");
    await host.setState(connectedWith("global-rules", "question-dismiss"));
    expect(dismiss(page, "m-1").disabled).toBe(false);
    await host.setState({ kind: "noHost", why: "Connection lost", reason: "error" });
    expect(inboxDialog(page)?.textContent).not.toMatch(/dismiss/i);
    expect(answerField(page, "m-1").value).toBe("Not sent");
    expect(host.asked.some(({ call }) => call.call === "questionDismiss" || call.call === "answer")).toBe(false);
  });

  it("dismisses just one without typing, refreshes the count and keeps the other draft, notes and Counsel approval", async () => {
    const p = project("p", { inboxForYou: 1 });
    const q = project("q", { inboxForYou: 3 });
    const held = [draft("m-8")];
    const host = makeHost([p, q], { p: board(p, 1), q: board(q, 2, held) });
    const page = await mountApp(host.link);
    const first = message("m-1", { kind: "question" });
    await press(bannerButton(page, "q"));
    await host.answerRead([first, message("m-2", { kind: "question", taskId: null }), message("m-3")]);
    typeDraft(answerField(page, "m-2"), "Still deciding");
    const button = dismiss(page, "m-1");
    expect(button.type).toBe("button");
    expect(button.disabled).toBe(false);
    expect(button.form?.querySelector("button[type=submit]")?.hasAttribute("disabled")).toBe(true);
    expect(document.getElementById(button.getAttribute("aria-describedby")!)?.textContent).toBe("Dismiss sends no reply and won’t resume T-1.");
    expect(dismiss(page, "m-2").form?.querySelector(".dialog-help")?.textContent).toBe("Dismiss sends no reply.");
    const before = host.asked.length;
    button.focus();
    await press(button);
    expect(host.asked.slice(before)).toEqual([{ project: "q", call: { call: "questionDismiss", message_id: "m-1" } }]);
    expect(button.disabled).toBe(true);
    expect(answerField(page, "m-2").disabled).toBe(false);
    expect(labels(page)).toEqual(["Open p.dev inbox (1)", "Open q.dev inbox (3)"]);

    host.setBoard("q", board(q, 1, held, 2));
    await host.finishAction(dismissed(first));
    expect(host.asked.slice(before + 1)).toEqual([{ project: "q", call: { call: "show" } }]);
    expect(labels(page)).toEqual(["Open p.dev inbox (1)", "Open q.dev inbox (2)"]);
    expect(inboxDialog(page)?.textContent).not.toContain(first.body);
    expect(answerField(page, "m-2").value).toBe("Still deciding");
    expect(document.activeElement).toBe(answerField(page, "m-2"));
    expect(inboxDialog(page)?.textContent).toContain("body of m-3");
    expect(approvals(page)).toEqual(["m-8"]);
  });

  it("keeps the question and draft on refusal, guards both actions while busy and clears on retry", async () => {
    const p = project("p", { inboxForYou: 1 });
    const host = makeHost([p], { p: board(p, 1) });
    const page = await mountApp(host.link);
    const first = message("m-1", { kind: "question" });
    await press(bannerButton(page, "p"));
    await host.answerRead([first]);
    const input = answerField(page, first.id);
    typeDraft(input, "Do not send this");
    const button = dismiss(page, first.id);
    const before = host.asked.length;
    button.focus();
    act(() => {
      button.click();
      button.click();
      input.form?.requestSubmit();
    });
    expect(input.form?.querySelector("button[type=submit]")?.hasAttribute("disabled")).toBe(true);
    await host.finishAction({ kind: "error", code: "refused", message: "Could not dismiss this question." });
    const action = { project: "p", call: { call: "questionDismiss", message_id: "m-1" } };
    expect(host.asked.slice(before)).toEqual([action]);
    expect(input.form?.querySelector("[role=alert]")?.textContent).toBe("Could not dismiss this question.");
    expect(answerField(page, first.id).value).toBe("Do not send this");
    expect(document.activeElement).toBe(input);
    expect(button.disabled).toBe(false);
    await press(button);
    expect(host.asked.slice(before)).toEqual([action, action]);
    host.setBoard("p", board(p, 0, [], 2));
    await host.finishAction(dismissed(first));
    expect(inboxDialog(page)?.querySelector("[role=alert], form")).toBeNull();
    expect(inboxDialog(page)?.textContent).toContain("Nothing new for you.");
    expect(document.activeElement).toBe(inboxClose(page));
    expect(labels(page)).toEqual([]);
    expect(barButton(page, "Inbox")?.textContent).toBe("Inbox");
  });

  it("leaves questions pending on Close or Esc and keeps Answer as the only form submission", async () => {
    const p = project("p", { inboxForYou: 1 });
    const host = makeHost([p], { p: board(p, 1) });
    const page = await mountApp(host.link);
    const first = message("m-1", { kind: "question" });
    for (const how of ["Close", "Esc"]) {
      await press(bannerButton(page, "p"));
      await host.answerRead([first]);
      const before = host.asked.length;
      if (how === "Close") {
        await press(inboxClose(page));
      } else {
        // jsdom doesn't perform the browser's Esc default (cancel, then close).
        const dialog = inboxDialog(page)!;
        act(() => {
          if (dialog.dispatchEvent(new Event("cancel", { cancelable: true }))) dialog.dispatchEvent(new Event("close"));
        });
      }
      expect(inboxDialog(page)).toBeNull();
      expect(host.asked.slice(before)).toEqual([]);
      expect(labels(page)).toEqual(["Open p.dev inbox (1)"]);
    }

    await press(bannerButton(page, "p"));
    await host.answerRead([first]);
    const input = answerField(page, first.id);
    const before = host.asked.length;
    act(() => input.form?.requestSubmit());
    expect(host.asked.slice(before)).toEqual([]);
    typeDraft(input, "  Green  ");
    act(() => input.form?.requestSubmit());
    expect(dismiss(page, first.id).disabled).toBe(true);
    expect(host.asked.slice(before)).toEqual([{ project: "p", call: { call: "answer", message_id: first.id, body: "Green" } }]);
    host.setBoard("p", board(p, 0, [], 2));
    await host.finishAction({ kind: "board", reply: { reply: "message", message: message("m-2", { kind: "answer", from: "you", to: "w1", replyTo: first.id, body: "Green" }) } });
    expect(inboxDialog(page)?.querySelector(".strip-answered")?.textContent).toBe("Answered.");
    expect(inboxDialog(page)?.querySelector("form")).toBeNull();
    expect(labels(page)).toEqual([]);
  });
});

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

  it("keeps a late read and its dismissal on the project they came from, separate from the current project's drafts", async () => {
    const p = project("p", { inboxForYou: 1 });
    const q = project("q", { inboxForYou: 2 });
    const host = makeHost([p, q], { p: board(p, 1), q: board(q, 1, [draft("m-9")]) });
    const page = await mountApp(host.link);

    // p's Inbox opened, shut while it is read, and q shown from the sidebar.
    await press(barButton(page, "Inbox"));
    expect(host.inboxAsked()).toEqual(["p"]);
    await press(inboxClose(page));
    expect(inboxDialog(page)).toBeNull();
    await press(sidebarSelect(page, "q"));
    expect(heading(page)).toBe("q.dev");

    // What p's read marked read is shown, as p's: q's draft is not p's to approve.
    const question = message("m-4", { kind: "question" });
    await host.answerRead([message("m-3"), question]);
    expect(inboxDialog(page)?.querySelector("[data-kind='note'] .strip-number")?.textContent).toBe("m-3");
    expect(approvals(page)).toEqual([]);
    const before = host.asked.length;
    await press(dismiss(page, question.id));
    expect(host.asked.slice(before)).toEqual([{ project: "p", call: { call: "questionDismiss", message_id: question.id } }]);

    // A reply for p after the person opened q cannot clear even a matching message id in q.
    await press(inboxClose(page));
    await press(bannerButton(page, "q"));
    await host.answerRead([{ ...question, body: "A question from q" }]);
    typeDraft(answerField(page, question.id), "For q");
    await host.finishAction(dismissed(question));
    expect(answerField(page, question.id).value).toBe("For q");
    expect(approvals(page)).toEqual(["m-9"]);

    await press(dismiss(page, question.id));
    await press(inboxDialog(page)?.querySelector(".inbox-approvals .quiet-button"));
    const edit = inboxDialog(page)!.querySelector<HTMLTextAreaElement>(".approval-edit")!;
    edit.focus();
    typeDraft(edit, "Still editing the Counsel draft");
    host.setBoard("q", board(q, 0, [draft("m-9")], 2));
    await host.finishAction(dismissed(question));
    expect(approvals(page)).toEqual(["m-9"]);
    expect(document.activeElement).toBe(edit);
    expect(edit.value).toBe("Still editing the Counsel draft");
    expect(inboxDialog(page)?.textContent).not.toContain("Nothing new for you.");
    expect(inboxDialog(page)?.textContent).not.toContain("A question from q");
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
