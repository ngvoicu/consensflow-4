// @vitest-environment jsdom
// The screens as they are drawn from a board: what is on them, and what is not. Drawn to
// markup and read back, so nothing here presses a button; what a press does is the host's,
// and is tested there.

import type { ReactElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardView } from "../bindings/BoardView";
import type { MessageView } from "../bindings/MessageView";
import type { SeatView } from "../bindings/SeatView";
import type { TaskState } from "../bindings/TaskState";
import type { TaskView } from "../bindings/TaskView";
import type { Bridge } from "../host/bridge";
import { type BoardActions, BoardPage } from "./Board";
import { ChangesOf, lineKind } from "./Changes";
import { Messages, StackDialog } from "./Dialogs";
import { DescribeDialog, NewProjectDialog, ProjectSettingsDialog, RenameDialog, SeatFields } from "./ProjectDialogs";
import { ProjectMenu } from "./ProjectMenu";
import { TerminalCard } from "./Dock";
import { TaskDrawer } from "./TaskDrawer";

const bridge: Bridge = { request: async () => ({ kind: "ok" }), onEvent: () => () => undefined };

const seat = (name: string, over: Partial<SeatView> = {}): SeatView => ({
  name,
  role: "worker",
  harness: "codex",
  model: "small",
  args: [],
  paneId: null,
  running: false,
  status: null,
  unread: 0,
  held: null,
  stopped: false, startedOn: null, note: null,
  ...over,
});
const chief = (over: Partial<SeatView> = {}) => seat("chief", { role: "chief", harness: "claude", model: "opus", ...over });
const task = (n: number, state: TaskState, assignee: string | null, over: Partial<TaskView> = {}): TaskView => ({
  id: `T-${n}`,
  title: `task ${n}`,
  brief: `brief ${n}`,
  state,
  assignee,
  result: null,
  copy: null,
  ...over,
});
const copyOf = (n: number) => ({ taskId: `T-${n}`, path: `/home/copies/p/T-${n}`, branch: `cf4/T-${n}`, baseCommit: "abc", carriedPaths: [], uncopiedMainChanges: [], gitName: `T-${n}` });
const board = (seats: SeatView[], tasks: TaskView[] = [], unreadForYou = 0): BoardView => ({ project: { slug: "p", name: "p", dir: "/p", description: null, paused: false }, seats, tasks, unreadForYou, change: 1 });

const nothing = () => undefined;
const actions = (shown: string[] = []): BoardActions => ({ shown, onShowTerminal: nothing, onHideTerminal: nothing, onOpenTask: nothing, onOpenStack: nothing, onInbox: nothing, onChanged: nothing });

/** The markup as a page, to ask it questions. */
function drawn(element: ReactElement): Document {
  return new DOMParser().parseFromString(`<!doctype html><body>${renderToStaticMarkup(element)}</body>`, "text/html");
}
const text = (node: Element | null | undefined) => (node?.textContent ?? "").replace(/\s+/g, " ").trim();
const texts = (page: Document, selector: string) => [...page.querySelectorAll(selector)].map(text);

afterEach(() => {
  localStorage.clear();
});

describe("the board", () => {
  it("has a column for each state, after the staff's", () => {
    const page = drawn(<BoardPage bridge={bridge} board={board([chief(), seat("w1")])} actions={actions()} />);
    expect(texts(page, ".kanban thead th")).toEqual(["Staff", "Backlog", "Queued", "Working", "Waiting", "Done", "Finished"]);
  });

  it("has a row for each worker under the workers' band, and none for the Chief while no task is on it", () => {
    const page = drawn(<BoardPage bridge={bridge} board={board([chief(), seat("w1"), seat("w2", { harness: "pi", model: null })])} actions={actions()} />);
    expect(text(page.querySelector(".group-name"))).toBe("Workers");
    expect(text(page.querySelector(".group-count"))).toBe("2 members");
    expect(texts(page, "tr[data-role='worker'] .row-name")).toEqual(["@w1", "@w2"]);
    expect(texts(page, "tr[data-role='worker'] .row-meta")).toEqual(["worker · Codex · small", "worker · Pi"]);
    expect(page.querySelector("tr[data-role='chief']")).toBeNull();
    expect([...page.querySelectorAll("tr[data-role='worker']")].map((row) => row.getAttribute("data-shade"))).toEqual(["odd", "even"]);
  });

  it("says one member of one", () => {
    const page = drawn(<BoardPage bridge={bridge} board={board([seat("w1")])} actions={actions()} />);
    expect(text(page.querySelector(".group-count"))).toBe("1 member");
  });

  it("puts a task nobody holds on the Chief's row, and each worker's tasks in its own row's columns", () => {
    const tasks = [task(1, "backlog", null), task(2, "working", "w1", { copy: copyOf(2) }), task(3, "done", "w1", { result: "3 tests added", copy: copyOf(3) })];
    const page = drawn(<BoardPage bridge={bridge} board={board([chief(), seat("w1")], tasks)} actions={actions()} />);
    const chiefRow = page.querySelector("tr[data-role='chief']");
    expect(text(chiefRow?.querySelector(".row-name"))).toBe("Chief of Staff");
    expect(text(chiefRow?.querySelector("td[data-state='backlog'] .card"))).toBe("T-1task 1nobody yet");
    const row = page.querySelector("tr[data-seat='w1']");
    expect(text(row?.querySelector("td[data-state='working'] .card-number"))).toBe("T-2");
    expect(row?.querySelector("td[data-state='working'] .card")?.getAttribute("data-state")).toBe("working");
    expect(text(row?.querySelector("td[data-state='working'] .card-route"))).toBe("cf4/T-2");
    // The result is on the card when the task is done.
    expect(text(row?.querySelector("td[data-state='done'] .card-result"))).toBe("3 tests added");
    expect(row?.querySelectorAll("td[data-state='backlog'] .card")).toHaveLength(0);
  });

  it("says on a finished task's card that its copy is kept, and nothing when it is not", () => {
    const tasks = [task(1, "finished", "w1", { copy: copyOf(1) }), task(2, "finished", "w1")];
    const page = drawn(<BoardPage bridge={bridge} board={board([seat("w1")], tasks)} actions={actions()} />);
    expect(texts(page, "td[data-state='finished'] .card-result")).toEqual(["Its copy is kept"]);
  });

  it("makes one stack of a crowded cell, with how many", () => {
    const tasks = [1, 2, 3, 4, 5].map((n) => task(n, "finished", "w1"));
    const page = drawn(<BoardPage bridge={bridge} board={board([seat("w1")], tasks)} actions={actions()} />);
    const cell = page.querySelector("tr[data-seat='w1'] td[data-state='finished']");
    expect(cell?.querySelectorAll(".card")).toHaveLength(0);
    expect(text(cell?.querySelector(".stack-count"))).toBe("5");
  });

  it("offers to show a worker's terminal, or to hide the one that is shown", () => {
    const page = drawn(<BoardPage bridge={bridge} board={board([seat("w1"), seat("w2")])} actions={actions(["w2"])} />);
    expect(page.querySelector("tr[data-seat='w1'] .row-tools button")?.getAttribute("aria-label")).toBe("Show @w1's terminal");
    expect(page.querySelector("tr[data-seat='w2'] .row-tools button")?.getAttribute("aria-label")).toBe("Hide @w2's terminal");
  });

  it("says what each worker is doing, and of one with no terminal why", () => {
    const gone = "its terminal is gone while T-2 is under way; start it again with: cf4 seat start w2";
    const seats = [
      seat("w1", { running: true, paneId: "p1", status: { state: "working", msg: "editing" }, held: "it is working", unread: 2 }),
      seat("w2", { held: gone }),
      seat("w3", { stopped: true }),
      seat("w4"),
    ];
    const tasks = [task(1, "working", "w1"), task(2, "working", "w2"), task(3, "working", "w3")];
    const page = drawn(<BoardPage bridge={bridge} board={board(seats, tasks)} actions={actions()} />);
    const row = (name: string) => page.querySelector(`tr[data-seat='${name}']`);
    expect(text(row("w1")?.querySelector(".row-status"))).toBe("Working: editing");
    expect(row("w1")?.querySelector(".lamp")?.getAttribute("data-state")).toBe("working");
    expect(text(row("w1")?.querySelector(".row-held"))).toBe("Held: it is working");
    expect(text(row("w1")?.querySelector(".row-unread"))).toBe("2 unread");
    // The board's own sentence, once, and the way on beside it.
    expect(text(row("w2")?.querySelector(".row-status"))).toBe("Terminal closed");
    expect(text(row("w2")?.querySelector(".row-held"))).toBe(gone);
    expect(text(row("w2"))).not.toContain("not running");
    expect(texts(page, "tr[data-seat='w2'] .row-tools .quiet-button")).toEqual(["Start"]);
    // No note, no line for one.
    expect(row("w1")?.querySelector(".row-note")).toBeNull();
    expect(text(row("w3")?.querySelector(".row-status"))).toBe("Stopped by you");
    expect(texts(page, "tr[data-seat='w3'] .row-tools .quiet-button")).toEqual(["Start"]);
    // A worker with no task has nothing to start.
    expect(text(row("w4")?.querySelector(".row-status"))).toBe("Ready for a task");
    expect(texts(page, "tr[data-seat='w4'] .row-tools .quiet-button")).toEqual([]);
    expect(texts(page, "tr[data-seat='w1'] .row-tools .quiet-button")).toEqual([]);
  });

  it("says of a worker changed while its terminal runs what that terminal runs", () => {
    const changed = seat("w1", { harness: "pi", model: "big", running: true, paneId: "p1", status: { state: "idle" }, startedOn: "codex (small)" });
    const page = drawn(<BoardPage bridge={bridge} board={board([changed, seat("w2")], [task(1, "working", "w1")])} actions={actions()} />);
    const row = page.querySelector("tr[data-seat='w1']");
    expect(text(row?.querySelector(".row-meta"))).toBe("worker · Pi · big, from its next start");
    expect(text(row?.querySelector(".row-runs"))).toBe("Its terminal runs Codex · small");
    expect(text(row?.querySelector(".row-status"))).toBe("Idle");
    expect(page.querySelector("tr[data-seat='w2'] .row-runs")).toBeNull();
  });

  it("folds the workers away when this browser kept it so, and says what in the fold needs the person", () => {
    localStorage.setItem("cf4.layout.board.groups.p", "folded");
    const seats = [seat("w1", { running: true, paneId: "p1", status: { state: "blocked", msg: "approve" } }), seat("w2")];
    const page = drawn(<BoardPage bridge={bridge} board={board(seats, [task(1, "working", "w1"), task(2, "done", "w2")])} actions={actions()} />);
    expect(page.querySelectorAll("tr[data-role='worker']")).toHaveLength(0);
    expect(page.querySelector(".fold-group")?.getAttribute("aria-expanded")).toBe("false");
    expect(texts(page, ".group-mark")).toEqual(["1 waiting for you", "1 done"]);
  });

  it("says how to add a seat while the project has none", () => {
    const page = drawn(<BoardPage bridge={bridge} board={board([])} actions={actions()} />);
    expect(text(page.querySelector(".board-empty"))).toBe("No seats yet. Add them in Project settings.");
    expect(page.querySelector(".kanban")).toBeNull();
  });
});

describe("what waits for the person, over the board", () => {
  it("says so when nothing does", () => {
    const page = drawn(<BoardPage bridge={bridge} board={board([chief()])} actions={actions()} />);
    expect(text(page.querySelector(".foryou-status"))).toBe("Nothing waiting");
    expect(page.querySelectorAll(".strip")).toHaveLength(0);
  });

  it("names each seat that waits in its terminal, with the way there, and what was written", () => {
    const seats = [chief({ running: true, paneId: "p0", status: { state: "blocked", msg: "allow cf4?" } }), seat("w1", { running: true, paneId: "p1", status: { state: "blocked" } })];
    const page = drawn(<BoardPage bridge={bridge} board={board(seats, [task(4, "working", "w1")], 2)} actions={actions()} />);
    expect(text(page.querySelector(".foryou-status"))).toBe("4 waiting");
    expect(texts(page, ".strip .strip-title")).toEqual([
      "The Chief of Staff waits for you in its terminal: allow cf4?",
      "@w1 waits for you in its terminal.",
      "2 messages were written to you on the board.",
    ]);
    expect(texts(page, ".strip .strip-number")).toEqual(["Chief", "T-4", "2"]);
    expect(texts(page, ".strip-actions button")).toEqual(["Show terminal", "Show terminal", "Read them"]);
  });
});

describe("a terminal's card", () => {
  const card = (one: SeatView, inHand = true) => drawn(<TerminalCard bridge={bridge} project="p" seat={one} inHand={inHand} since={1} lit={false} onKeys={nothing} onHide={nothing} onChanged={nothing} />);

  it("is the Chief's to type in: no switch, and no way to hide it", () => {
    const page = card(chief());
    expect(text(page.querySelector(".terminal-name"))).toBe("Chief of Staff");
    expect(page.querySelector("[role='switch']")).toBeNull();
    expect(page.querySelector(".terminal-head .icon-button")).toBeNull();
    expect(text(page.querySelector(".terminal-meta"))).toBe("Claude Code · opus");
  });

  it("is read only for a worker until the person switches typing on, and can be hidden", () => {
    const page = card(seat("w1"));
    const typing = page.querySelector("[role='switch']");
    expect(typing?.getAttribute("aria-checked")).toBe("false");
    expect(text(typing)).toBe("Read only");
    expect(page.querySelector(".terminal-card")?.hasAttribute("data-typing")).toBe(false);
    expect(page.querySelector(".terminal-head .icon-button")?.getAttribute("aria-label")).toBe("Hide @w1's terminal");
  });

  it("says of a seat with no terminal what it waits for, and offers Start only where it would start", () => {
    const gone = "its terminal is gone while T-2 is under way; start it again with: cf4 seat start w1";
    const lost = card(seat("w1", { held: gone }));
    expect(text(lost.querySelector(".terminal-off-what"))).toBe("Its terminal is not running.");
    expect(text(lost.querySelector(".terminal-off-why"))).toBe(gone);
    expect(texts(lost, ".terminal-off button")).toEqual(["Start it"]);
    // Said once: the reason is not also a note in the card's head.
    expect(lost.querySelectorAll(".terminal-note")).toHaveLength(0);

    const stopped = card(seat("w1", { stopped: true }), false);
    expect(text(stopped.querySelector(".terminal-off-what"))).toBe("You stopped it.");
    expect(texts(stopped, ".terminal-off button")).toEqual(["Start it"]);

    const free = card(seat("w1"), false);
    expect(text(free.querySelector(".terminal-off-what"))).toBe("It holds no task.");
    expect(texts(free, ".terminal-off button")).toEqual([]);
    // No terminal, so nothing to stop.
    expect(texts(free, ".terminal-tools .quiet-button")).toEqual(["Read only"]);
  });

  it("is lit when it is the one typed into", () => {
    const page = drawn(<TerminalCard bridge={bridge} project="p" seat={chief()} inHand since={1} lit onKeys={nothing} onHide={nothing} onChanged={nothing} />);
    expect(page.querySelector(".terminal-card")?.getAttribute("data-focused")).toBe("true");
  });
});

describe("a task's drawer", () => {
  const drawer = (one: TaskView, seats: SeatView[] = [chief(), seat("w1"), seat("w2")]) => drawn(<TaskDrawer bridge={bridge} board={board(seats, [one])} task={one} onClose={nothing} onChanged={nothing} />);

  it("says how the task stands and who holds it", () => {
    const page = drawer(task(3, "working", "w1", { copy: copyOf(3) }));
    expect(text(page.querySelector(".drawer-title"))).toBe("T-3task 3");
    expect(text(page.querySelector(".drawer-meta"))).toBe("Working · held by @w1 (Codex) · cf4/T-3");
    expect(page.querySelector(".drawer")?.getAttribute("data-state")).toBe("working");
    expect(texts(page, ".drawer-top button")).toEqual(["Close"]);
  });

  it("offers a done task to be accepted or sent back, with its changes open", () => {
    const page = drawer(task(3, "done", "w1", { result: "done it", copy: copyOf(3) }));
    expect(texts(page, ".drawer-top .primary-button")).toEqual(["Accept: merge it into the project"]);
    expect(texts(page, "[data-section='rework'] button")).toEqual(["Send it back"]);
    expect(page.querySelector("[data-section='rework'] button")?.hasAttribute("disabled")).toBe(true);
    expect(text(page.querySelector("[data-section='result'] .drawer-text"))).toBe("done it");
    expect(page.querySelector("details[data-section='changes']")?.hasAttribute("open")).toBe(true);
  });

  it("offers a task nobody holds to be given to a worker, and never to the Chief", () => {
    const page = drawer(task(1, "backlog", null));
    expect(texts(page, ".drawer-actions option")).toEqual(["@w1 · Codex", "@w2 · Codex"]);
    expect(texts(page, ".drawer-actions .primary-button")).toEqual(["Give it to this worker"]);
    expect(text(page.querySelector(".drawer-meta"))).toBe("Backlog · held by nobody yet");
  });

  it("offers the careful removal of a kept copy first, and the other only after the board named what it holds", () => {
    const page = drawer(task(2, "finished", "w1", { copy: copyOf(2) }));
    expect(texts(page, "[data-section='kept'] button")).toEqual(["Remove it if nothing would be lost"]);
    expect(text(page.querySelector(".drawer-path"))).toBe("/home/copies/p/T-2");
  });

  it("offers nothing to do with a task under way or finished with no copy", () => {
    expect(texts(drawer(task(2, "working", "w1")), ".drawer button")).toEqual(["Close"]);
    expect(texts(drawer(task(2, "finished", "w1")), ".drawer button")).toEqual(["Close"]);
  });
});

describe("what a task changed", () => {
  it("knows a patch's lines by the sign git puts before them", () => {
    expect(["diff --git a/x b/x", "index 1..2 100644", "--- a/x", "+++ b/x", "@@ -1 +1 @@", "+new", "-old", " same", ""].map(lineKind)).toEqual(["file", "file", "file", "file", "place", "added", "removed", "same", "same"]);
  });

  it("lists the files, then the patch line by line", () => {
    const page = drawn(<ChangesOf diff={{ taskId: "T-1", branch: "cf4/T-1", baseCommit: "abc", files: [{ path: "a.txt", kind: "added" }], patch: "+++ b/a.txt\n+hi", notes: [], conflicts: [], withheld: false }} />);
    expect(texts(page, ".changed-files li")).toEqual(["addeda.txt"]);
    // The task and how many, whatever the picture is of: no branch, and no word of what an
    // accept would do (the picture of work that conflicts is not that).
    expect(page.querySelector(".changed-files")?.getAttribute("aria-label")).toBe("T-1: 1 file");
    const conflicting = drawn(<ChangesOf diff={{ taskId: "T-1", branch: "cf4/T-1", baseCommit: "abc", files: [{ path: "a.txt", kind: "modified" }, { path: "b.txt", kind: "added" }], patch: "+++ b/a.txt\n+hi", notes: ["It conflicts with the project in a.txt."], conflicts: ["a.txt"], withheld: false }} />);
    expect(conflicting.querySelector(".changed-files")?.getAttribute("aria-label")).toBe("T-1: 2 files");
    expect([...page.querySelectorAll(".patch-line")].map((line) => line.getAttribute("data-line"))).toEqual(["file", "added"]);
  });

  it("says first what the patch does not show", () => {
    const note = "A git repository of its own is inside the copy: vendor. Git would record only a link to it, and none of its files: an accept refuses it.";
    const page = drawn(<ChangesOf diff={{ taskId: "T-1", branch: "cf4/T-1", baseCommit: "abc", files: [{ path: "vendor", kind: "added" }], patch: "+Subproject commit 0123", notes: [note], conflicts: [], withheld: false }} />);
    expect(texts(page, ".changes-note")).toEqual([note]);
    expect(page.body.firstElementChild?.className).toBe("changes-note");
    // And when nothing else is changed.
    const bare = drawn(<ChangesOf diff={{ taskId: "T-1", branch: "cf4/T-1", baseCommit: "abc", files: [], patch: "", notes: [note], conflicts: [], withheld: false }} />);
    expect(texts(bare, ".changes-note")).toEqual([note]);
    // Which is not "nothing is changed": something was just said of the copy.
    expect(texts(bare, ".drawer-hint")).toEqual(["Its work would change nothing in the project."]);
  });

  it("shows what the board says of a seat on its row, as it stands", () => {
    // What was done about what a seat's earlier terminal left running is said on the
    // seat's line. The window showed why a seat was held, and never this: pressed in the
    // window, Resume ended a worker's old command and said so only on the command line.
    const said = "left running in its copy by an earlier terminal of its, or by something that terminal had started, and it was ended: sleep (pid 94104)";
    const seats = [seat("w1", { running: true, paneId: "p1", status: { state: "working" }, note: said }), seat("w2")];
    const page = drawn(<BoardPage bridge={bridge} board={board(seats, [task(1, "working", "w1")])} actions={actions()} />);
    const note = page.querySelector("tr[data-seat='w1'] .row-note");
    expect(text(note)).toBe(said);
    expect(note?.getAttribute("role")).toBe("note");
    expect(page.querySelector("tr[data-seat='w2'] .row-note")).toBeNull();
  });

  it("says what an accept would do when nothing would change", () => {
    const page = drawn(<ChangesOf diff={{ taskId: "T-1", branch: "cf4/T-1", baseCommit: "abc", files: [], patch: "", notes: [], conflicts: [], withheld: false }} />);
    expect(text(page.body)).toBe("Its work would change nothing in the project.");
  });

  it("says that the changes are not shown, and why, of work that is not drawn", () => {
    // Work that holds a file only lent to its copy: not drawn, which is another thing
    // than nothing being changed.
    const note = "Its work holds files that are only lent to the copy: .env.local.";
    const page = drawn(<ChangesOf diff={{ taskId: "T-1", branch: "cf4/T-1", baseCommit: "abc", files: [], patch: "", notes: [note], conflicts: ["(files that are only lent to the copy are in its work)"], withheld: true }} />);
    expect(texts(page, ".changes-note")).toEqual([note]);
    expect(text(page.body)).toContain("Its changes are not shown.");
    expect(text(page.body)).not.toContain("Nothing is changed");
  });
});

describe("what was written to the person", () => {
  const message = (id: string, kind: MessageView["kind"], body: string): MessageView => ({ id, from: "chief", to: "you", taskId: "T-1", kind, body, replyTo: null, createdAtMs: 0 });

  it("has an answer's place under a question that is not answered, and under nothing else", () => {
    const page = drawn(
      <Messages messages={[message("m-1", "question", "which?"), message("m-2", "question", "when?"), message("m-3", "note", "fyi")]} answers={{}} sent={{ "m-2": true }} onType={nothing} onAnswer={nothing} />,
    );
    const strips = [...page.querySelectorAll(".strip")];
    expect(strips.map((strip) => strip.getAttribute("data-kind"))).toEqual(["question", "question", "note"]);
    expect(strips[0]?.querySelector("input")?.getAttribute("aria-label")).toBe("Your answer to m-1");
    expect(text(strips[1]?.querySelector(".strip-answered"))).toBe("Answered.");
    expect(strips[1]?.querySelector("input")).toBeNull();
    expect(strips[2]?.querySelector("input")).toBeNull();
    expect(text(strips[0]?.querySelector(".strip-route"))).toBe("question from chief · T-1");
  });

  it("lists a stack's tasks as the board's own cards", () => {
    const page = drawn(<StackDialog title="Finished · @w1" tasks={[task(5, "finished", "w1"), task(4, "finished", "w1")]} onOpen={nothing} onClose={nothing} />);
    expect(text(page.querySelector("h2"))).toBe("2 tasks: Finished · @w1");
    expect(texts(page, ".card-number")).toEqual(["T-5", "T-4"]);
  });
});

describe("a project's menu and its dialogs", () => {
  const project = { slug: "demo", name: "The demo", dir: "/work/demo", description: "what it is for", paused: false };

  it("offers Rename, Description and Project settings, as a menu named for the project", () => {
    const page = drawn(<ProjectMenu name="The demo" at={{ x: 10, y: 20 }} onChoose={nothing} onClose={nothing} />);
    const menu = page.querySelector("[role='menu']");
    expect(menu?.getAttribute("aria-label")).toBe("The demo");
    expect(texts(page, "[role='menuitem']")).toEqual(["Rename…", "Description…", "Project settings…"]);
  });

  it("opens Rename on the name the project has, which may not be left empty", () => {
    const page = drawn(<RenameDialog bridge={bridge} project={project} onSaid={nothing} onClose={nothing} />);
    expect(text(page.querySelector("h2"))).toBe("Rename project");
    const field = page.querySelector("input");
    expect(field?.getAttribute("value")).toBe("The demo");
    expect(field?.hasAttribute("required")).toBe(true);
    expect(field?.getAttribute("maxlength")).toBe("100");
    // The short name cf4 knows it by is said to stay.
    expect(text(page.querySelector(".dialog-help"))).toContain("For cf4 it stays demo.");
    expect(texts(page, ".dialog-actions button")).toEqual(["Cancel", "Rename"]);
  });

  it("opens Description on what was written, which may be left empty, and says no agent is told it", () => {
    const page = drawn(<DescribeDialog bridge={bridge} project={project} onSaid={nothing} onClose={nothing} />);
    const field = page.querySelector("input");
    expect(field?.getAttribute("value")).toBe("what it is for");
    expect(field?.hasAttribute("required")).toBe(false);
    expect(field?.getAttribute("maxlength")).toBe("200");
    expect(text(page.querySelector(".dialog-help"))).toContain("no agent is told it");
    const empty = drawn(<DescribeDialog bridge={bridge} project={{ ...project, description: null }} onSaid={nothing} onClose={nothing} />);
    expect(empty.querySelector("input")?.getAttribute("value")).toBe("");
  });

  it("lists the staff in Project settings, the Chief first, each with what it runs on and a way to change it", () => {
    const seats = [seat("w1", { args: ["-a", "never"] }), chief(), seat("w2", { harness: "pi", model: null })];
    const page = drawn(<ProjectSettingsDialog bridge={bridge} board={board(seats)} onChanged={nothing} onClose={nothing} />);
    expect(text(page.querySelector("h2"))).toBe("Project settings");
    expect(texts(page, ".staff tbody tr")).toEqual([
      "Chief of Staff chiefClaude Code · opusnoneChange",
      "@w1 workerCodex · small-a neverChange",
      "@w2 workerPinoneChange",
    ]);
    expect([...page.querySelectorAll(".staff button")].map((button) => button.getAttribute("aria-label"))).toEqual(["Change chief", "Change w1", "Change w2"]);
    // A worker can be added; the Chief only where there is none.
    expect(texts(page, ".staff-tools button")).toEqual(["Add a worker"]);
    const none = drawn(<ProjectSettingsDialog bridge={bridge} board={board([seat("w1")])} onChanged={nothing} onClose={nothing} />);
    expect(texts(none, ".staff-tools button")).toEqual(["Add a worker", "Add the Chief"]);
  });

  it("asks for a new project's folder, its name, its Chief and its workers, and starts them together", () => {
    const page = drawn(<NewProjectDialog bridge={bridge} onStarted={nothing} onClose={nothing} />);
    expect(text(page.querySelector("h2"))).toBe("New project");
    const folder = page.querySelector("input[name='directory']");
    expect(folder?.hasAttribute("required")).toBe(true);
    // In a plain browser there is no dialog of the system's to choose with: the path is typed.
    expect(page.querySelector(".folder-pick button")).toBeNull();
    expect(texts(page, "legend")).toEqual(["The Chief", "Workers"]);
    expect(texts(page, ".dialog-actions button")).toEqual(["Cancel", "Start project"]);
    const inApp = drawn(<NewProjectDialog bridge={bridge} chooseFolder={async () => null} onStarted={nothing} onClose={nothing} />);
    expect(text(inApp.querySelector(".folder-pick button"))).toBe("Choose…");
  });

  it("marks a harness that is not found on this computer, and shows one the host does not list as it is", () => {
    const harnesses = [
      { id: "claude", installed: true },
      { id: "devin", installed: false },
    ];
    const page = drawn(<SeatFields draft={{ name: "w1", harness: "gone", model: "", args: "" }} harnesses={harnesses} onChange={nothing} about="w1" />);
    expect(texts(page, "option")).toEqual(["Claude Code", "Devin (not found on this computer)", "gone (not found on this computer)"]);
    expect(page.querySelector("textarea")?.getAttribute("aria-label")).toBe("Arguments for w1");
  });
});
