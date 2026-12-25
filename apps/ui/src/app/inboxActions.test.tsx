// @vitest-environment jsdom
// Direct action buttons on Inbox cards (Show terminal, Open T-<n>, Open report, Open in Routines) for actionable board notes
// and member messages, strictly scoped to the open project's live board.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardView } from "../bindings/BoardView";
import type { MemberView } from "../bindings/MemberView";
import type { MessageView } from "../bindings/MessageView";
import type { TaskView } from "../bindings/TaskView";
import type { Bridge } from "../host/bridge";
import { InboxDialog, inboxMessageActions } from "./Dialogs";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
if (!HTMLDialogElement.prototype.showModal) {
  HTMLDialogElement.prototype.showModal = function showModal() {
    this.setAttribute("open", "");
  };
}
if (!HTMLDialogElement.prototype.close) {
  HTMLDialogElement.prototype.close = function close() {
    this.removeAttribute("open");
  };
}

const bridge: Bridge = { request: async () => ({ kind: "ok" }), onEvent: () => () => undefined };

const makeMember = (name: string, over: Partial<MemberView> = {}): MemberView => ({
  name,
  role: "worker",
  harness: "codex",
  model: "small",
  effort: null,
  modelName: null,
  args: [],
  paneId: null,
  running: false,
  status: null,
  unread: 0,
  held: null,
  stopped: false,
  startedOn: null,
  restartsAtRest: false,
  isConsensusCoordinator: false,
  inConsensus: false,
  switchingTo: null,
  atRest: false,
  note: null,
  availability: { state: "available" as const },
  terminals: [],
  tier: over.role === "chief" || over.role === "counsel" ? null : "standard",
  ...over,
});

const makeTask = (id: string, assignee: string | null): TaskView => ({
  id,
  title: `Task ${id}`,
  brief: "brief",
  state: "working",
  assignee,
  result: null,
  changedAtMs: 0,
  routed: null,
});

const makeBoard = (slug: string, members: MemberView[], tasks: TaskView[]): BoardView => ({
  project: { slug, name: slug, dir: `/work/${slug}`, description: null, paused: false },
  members,
  tasks,
  pendingApprovals: [],
  unreadForYou: 0,
  defaultTeamDiffering: [],
  change: 1,
});

let host: HTMLDivElement | null = null;
let root: Root | null = null;

function mount(ui: React.ReactElement): HTMLDivElement {
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
  act(() => {
    root?.render(ui);
  });
  return host;
}

afterEach(() => {
  act(() => {
    root?.unmount();
  });
  root = null;
  host?.remove();
  host = null;
});

describe("InboxDialog direct action buttons", () => {
  it("renders Show terminal and Open task buttons on actionable board notes and closes Inbox on click", () => {
    const chief = makeMember("chief", { role: "chief", running: true, paneId: "pane-chief" });
    const w5 = makeMember("w5", {
      running: true,
      paneId: "pane-w5",
      terminals: [
        {
          task: "T-1759",
          paneId: "pane-w5",
          running: true,
          status: { state: "blocked", kind: "permission", msg: "permission prompt" },
          held: null,
        },
      ],
    });
    const w2 = makeMember("w2", { running: false, paneId: null, terminals: [] });
    const liveBoard = makeBoard("providers-dev", [chief, w5, w2], [makeTask("T-1759", "w5"), makeTask("T-1760", "w2")]);

    const messages: MessageView[] = [
      {
        id: "m-5562",
        from: "board",
        fromRole: null,
        to: "you",
        taskId: "T-1759",
        kind: "note",
        body: "Worker w5 on T-1759 is waiting for permission approval in its terminal: permission prompt. Open its terminal (cf4 screen w5 T-1759) and answer it there.",
        replyTo: null,
        createdAtMs: 0,
      },
      {
        id: "m-5563",
        from: "board",
        fromRole: null,
        to: "you",
        taskId: "T-1760",
        kind: "note",
        body: "Worker w2 on T-1760 exited earlier (cf4 screen w2 T-1760).",
        replyTo: null,
        createdAtMs: 0,
      },
      {
        id: "m-5564",
        from: "board",
        fromRole: null,
        to: "you",
        taskId: null,
        kind: "note",
        body: "Chief hit a harness error. See `cf4 screen chief`, or stop it and start it.",
        replyTo: null,
        createdAtMs: 0,
      },
    ];

    const shownTerms: Array<[string, string | null]> = [];
    const openedTasks: string[] = [];
    let closed = 0;

    const page = mount(
      <InboxDialog
        bridge={bridge}
        shown={{ project: "providers-dev", reading: false, messages, problem: null }}
        board={liveBoard}
        canDismiss={() => true}
        onShowTerminal={(who, tid) => shownTerms.push([who, tid])}
        onOpenTask={(tid) => openedTasks.push(tid)}
        onChanged={() => undefined}
        onClose={() => {
          closed += 1;
        }}
      />,
    );

    const strips = [...page.querySelectorAll(".strip")];
    expect(strips).toHaveLength(3);

    // 1. Live blocked worker gets prominent primary Show terminal + quiet Open T-1759.
    const w5Btns = [...(strips[0]?.querySelectorAll("button") ?? [])];
    expect(w5Btns.map((b) => [b.textContent?.trim(), b.className])).toEqual([
      ["Show terminal", "primary-button"],
      ["Open T-1759", "quiet-button"],
    ]);
    act(() => {
      w5Btns[0]?.click();
      w5Btns[1]?.click();
    });
    expect(shownTerms).toEqual([["w5", "T-1759"]]);
    expect(openedTasks).toEqual(["T-1759"]);
    expect(closed).toBe(2);

    // 2. Exited worker without an open terminal gets only Open T-1760 (no broken Show terminal).
    const w2Btns = [...(strips[1]?.querySelectorAll("button") ?? [])];
    expect(w2Btns.map((b) => b.textContent?.trim())).toEqual(["Open T-1760"]);

    // 3. Standing member note (chief, no taskId) gets primary Show terminal targeting (chief, null).
    const chiefBtns = [...(strips[2]?.querySelectorAll("button") ?? [])];
    expect(chiefBtns.map((b) => [b.textContent?.trim(), b.className])).toEqual([["Show terminal", "primary-button"]]);
    act(() => {
      chiefBtns[0]?.click();
    });
    expect(shownTerms).toEqual([
      ["w5", "T-1759"],
      ["chief", null],
    ]);
  });

  it("offers Open report on a routine's report from the board alone, where the host keeps routines", () => {
    const body = 'Routine "Morning check", round 127: the report\n\n@c1:\nNothing urgent.';
    const message = (id: string, from: string): MessageView => ({ id, from, fromRole: from === "board" ? null : "chief", to: "you", taskId: null, kind: "note", body, replyTo: null, createdAtMs: 0 });
    const done: string[] = [];
    const inbox = (onOpenReport?: (round: number) => void) => (
      <InboxDialog
        bridge={bridge}
        shown={{ project: "demo", reading: false, messages: [message("m-1", "board"), message("m-2", "chief")], problem: null }}
        board={makeBoard("demo", [makeMember("chief", { role: "chief" })], [])}
        onShowTerminal={() => undefined}
        onOpenTask={() => undefined}
        onOpenReport={onOpenReport}
        onChanged={() => undefined}
        onClose={() => done.push("closed")}
      />
    );
    const page = mount(inbox((round) => done.push(`report ${round}`)));
    const buttons = () => [...page.querySelectorAll<HTMLButtonElement>("button")].filter((one) => one.textContent === "Open report");
    expect(buttons()).toHaveLength(1);
    expect(buttons()[0]?.getAttribute("aria-label")).toBe("Open report of round 127");
    act(() => buttons()[0]?.click());
    expect(done).toEqual(["closed", "report 127"]);
    act(() => root?.render(inbox()));
    expect(buttons()).toHaveLength(0);
  });

  it.each([
    { kind: "scheduled", body: 'Routine draft "Morning check" (#4) from @c1: off until you turn it on.\n\n- Runs: Mon 09:00 (UTC)' },
    { kind: "on-demand", body: 'Routine draft "Morning check" (#4) from @c1: on demand, runs only when you press Run now.\n\n- Runs: On demand (runs only when you press Run now)' },
  ])("offers Open in Routines on a $kind routine a Counsel drafted, from the board alone, where the host keeps routines", ({ body }) => {
    const message = (id: string, from: string, words = body): MessageView => ({ id, from, fromRole: from === "board" ? null : "counsel", to: "you", taskId: null, kind: "note", body: words, replyTo: null, createdAtMs: 0 });
    const done: string[] = [];
    const inbox = (onOpenRoutine?: (id: number) => void, of = "demo") => (
      <InboxDialog
        bridge={bridge}
        shown={{ project: "demo", reading: false, messages: [message("m-1", "board"), message("m-2", "c1"), message("m-3", "board", `See:\n${body}`)], problem: null }}
        board={makeBoard(of, [makeMember("c1", { role: "counsel" })], [])}
        onOpenRoutine={onOpenRoutine}
        onChanged={() => undefined}
        onClose={() => done.push("closed")}
      />
    );
    const open = (id: number) => done.push(`routine ${id}`);
    const page = mount(inbox(open));
    const buttons = () => [...page.querySelectorAll<HTMLButtonElement>("button")].filter((one) => one.textContent === "Open in Routines");
    expect(buttons().map((one) => [one.closest("li")?.querySelector(".strip-number")?.textContent, one.getAttribute("aria-label")])).toEqual([["m-1", "Open in Routines: draft #4"]]);
    act(() => buttons()[0]?.click());
    expect(done).toEqual(["closed", "routine 4"]);
    act(() => root?.render(inbox()));
    expect(buttons()).toHaveLength(0);
    // Another project's board is loaded: its routines are not the ones the message is of.
    act(() => root?.render(inbox(open, "other")));
    expect(buttons()).toHaveLength(0);
    // A draft whose prompt quotes `cf4 screen ...` must not gain spurious Show terminal / Open T-n buttons.
    const promptWithScreen = `${body}\n\nPrompt:\nOpen terminal: cf4 screen w1 T-4`;
    const boardWithLive = makeBoard(
      "demo",
      [
        makeMember("w1", {
          role: "worker",
          running: true,
          paneId: "pane-w1",
          terminals: [{ task: "T-4", paneId: "pane-w1", running: true, status: null, held: null }],
        }),
      ],
      [makeTask("T-4", "w1")],
    );
    expect(inboxMessageActions(message("m-4", "board", promptWithScreen), "demo", boardWithLive)).toEqual({
      terminal: null,
      taskId: null,
      reportRound: null,
      draftedRoutine: 4,
    });
  });

  it("never leaks Inbox action buttons from a different project's loaded board", () => {
    const otherBoard = makeBoard("demo", [makeMember("chief", { role: "chief", running: true, paneId: "pane-chief" })], [makeTask("T-1", "chief")]);
    const page = mount(
      <InboxDialog
        bridge={bridge}
        shown={{
          project: "other-project",
          reading: false,
          messages: [
            {
              id: "m-9",
              from: "board",
              fromRole: null,
              to: "you",
              taskId: "T-1",
              kind: "note",
              body: "See cf4 screen chief",
              replyTo: null,
              createdAtMs: 0,
            },
          ],
          problem: null,
        }}
        board={otherBoard}
        onShowTerminal={() => undefined}
        onOpenTask={() => undefined}
        onChanged={() => undefined}
        onClose={() => undefined}
      />,
    );
    expect(page.querySelectorAll(".strip button")).toHaveLength(0);
  });

  it("does not silently redirect an explicit cf4 screen member reference to a reassigned task holder", () => {
    const w1 = makeMember("w1", {
      running: true,
      paneId: "pane-w1",
      terminals: [{ task: "T-1759", paneId: "pane-w1", running: true, status: null, held: null }],
    });
    const w5 = makeMember("w5", { running: false, paneId: null, terminals: [] });
    const liveBoard = makeBoard("providers-dev", [w1, w5], [makeTask("T-1759", "w1")]);
    const page = mount(
      <InboxDialog
        bridge={bridge}
        shown={{
          project: "providers-dev",
          reading: false,
          messages: [
            {
              id: "m-5565",
              from: "board",
              fromRole: null,
              to: "you",
              taskId: "T-1759",
              kind: "note",
              body: "Worker w5 on T-1759 exited (cf4 screen w5 T-1759).",
              replyTo: null,
              createdAtMs: 0,
            },
          ],
          problem: null,
        }}
        board={liveBoard}
        onShowTerminal={() => undefined}
        onOpenTask={() => undefined}
        onChanged={() => undefined}
        onClose={() => undefined}
      />,
    );
    const btns = [...page.querySelectorAll(".strip button")];
    expect(btns.map((b) => b.textContent?.trim())).toEqual(["Open T-1759"]);
  });
});
