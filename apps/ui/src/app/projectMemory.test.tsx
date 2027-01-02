// @vitest-environment jsdom
// Memory: the top bar's way in beside Specs, and the dialog that reads, searches,
// saves and withdraws entries with the board's `memorySearch`, `memorySave` and `memoryWithdraw`.

import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { MemberView } from "../bindings/MemberView";
import type { MemoryRecordView } from "../bindings/MemoryRecordView";
import type { ProjectView } from "../bindings/ProjectView";
import type { Bridge } from "../host/bridge";
import { FIXTURE_BOARD, fixtureLink, fixtureMemorySearch } from "../host/fixture";
import type { Link, LinkState } from "../host/link";
import { App } from "./App";
import { ProjectMemoryDialog } from "./ProjectDialogs";
import {
  MEMORY_ATTEMPT_LABELS,
  MEMORY_BASIS_LABELS,
  MEMORY_KIND_LABELS,
  MEMORY_LIMITATION_LABELS,
  MEMORY_SEARCH_LIMIT,
  MEMORY_TOPICS,
  MEMORY_VERDICT_LABELS,
  memoryHandleOf,
  normalizeSummary,
  retirementsOf,
  summaryBytes,
} from "./projectMemory";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

const BASE = Date.UTC(2026, 11, 18, 9, 0);

const rec = (n: number, over: Partial<MemoryRecordView> = {}): MemoryRecordView => ({
  handle: `M-${n}`,
  author: "w1",
  authorRole: "worker",
  createdAtMs: BASE + n * 60_000,
  origin: "finish",
  scope: "task",
  kind: "finding",
  topic: "risk",
  summary: `summary ${n}`,
  limitation: "none_stated",
  basis: "observed",
  ...over,
});

/** Oldest first: four current entries (M-2, M-3, M-4, M-6) and three that show with history only. */
const MEMORY: MemoryRecordView[] = [
  rec(1, { author: "chief", authorRole: "chief", origin: "save", scope: "project", basis: "reported", kind: "decision", topic: "choice", summary: "Reminders go by email only", supersededBy: "M-6", supersededByAuthor: "you", supersededByRole: "person" }),
  rec(2, { sourceTaskId: "T-2", kind: "verification", topic: "test", verdict: "pass", summary: "The list API answers as the page expects" }),
  rec(3, { author: "w2", sourceTaskId: "T-5", kind: "attempt", topic: "change", attempt: "failed", limitation: "partial", summary: "Rounding in the database lost the half units" }),
  rec(4, { author: "w2", sourceTaskId: "T-5", basis: "reported", limitation: "unknown", summary: "Quantities are formatted in two places" }),
  rec(5, { sourceTaskId: "T-4", topic: "gap", summary: "The list has no order", withdrawnAtMs: BASE + 9 * 60_000, withdrawnByName: "chief", withdrawnByRole: "chief" }),
  rec(6, { author: "you", authorRole: "person", origin: "save", scope: "project", kind: "decision", topic: "choice", supersedes: "M-1", summary: "Reminders go by push first" }),
  rec(7, { author: "w3", sourceTaskId: "T-9", sourceCancelled: true, kind: "verification", topic: "test", verdict: "inconclusive", summary: "Nine of twelve rows came through" }),
];

type MemoryCall = "memorySearch" | "memorySave" | "memoryWithdraw";
type SearchCall = Extract<BoardCall, { call: "memorySearch" }>;

const chief: MemberView = {
  name: "chief",
  role: "chief",
  harness: "claude",
  model: null,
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
  tier: null,
  terminals: [],
};

/**
 * A host with one project and its memory: it searches as the preview's made-up host does, saves
 * as the person, withdraws, and refuses whichever call the test says (`refuse`), in its words.
 */
function makeHost(options: { memory?: MemoryRecordView[]; projects?: ProjectView[] } = {}) {
  const memory = (options.memory ?? MEMORY).map((one) => ({ ...one }));
  const projects = options.projects ?? [{ slug: "p", name: "Proj", dir: "/p", description: null, paused: false }];
  const calls: BoardCall[] = [];
  const refusals: Partial<Record<MemoryCall, string>> = {};
  /** While set, each search waits here until the test lets it go. */
  let held: Array<() => void> | null = null;

  const answer = async (call: BoardCall, project: string | null): Promise<HostResponse> => {
    const board = (reply: Extract<HostResponse, { kind: "board" }>["reply"]): HostResponse => ({ kind: "board", reply });
    const of = projects.find((one) => one.slug === project);
    switch (call.call) {
      case "projectList":
        return board({ reply: "projects", projects });
      case "show": {
        const view: BoardView = { project: of ?? projects[0]!, members: [chief], tasks: [], unreadForYou: 0, defaultTeamDiffering: [], change: 1 };
        return of ? board({ reply: "board", board: view }) : { kind: "error", code: "refused", message: "no such project" };
      }
      case "memorySearch": {
        if (held) await new Promise<void>((go) => held?.push(go));
        if (refusals.memorySearch) break;
        return board({ reply: "memorySearch", ...fixtureMemorySearch(memory, call) });
      }
      case "memorySave": {
        if (refusals.memorySave) break;
        const { call: _, task_id: __, supersedes, ...fields } = call;
        const saved = rec(memory.length + 1, { ...fields, author: "you", authorRole: "person", origin: "save", scope: "project", ...(supersedes ? { supersedes } : {}) });
        memory.push(saved);
        return board({ reply: "memorySaved", saved: { handle: saved.handle, origin: "save", scope: "project", kind: saved.kind, topic: saved.topic } });
      }
      case "memoryWithdraw": {
        if (refusals.memoryWithdraw) break;
        const withdrawn = { withdrawnAtMs: BASE, withdrawnByName: "you", withdrawnByRole: "person" };
        Object.assign(memory.find((one) => one.handle === call.handle) ?? {}, withdrawn);
        return board({ reply: "memoryWithdrawn", withdrawn: { handle: call.handle, ...withdrawn } });
      }
      default:
        return { kind: "ok" };
    }
    return { kind: "error", code: "refused", message: refusals[call.call] ?? "refused" };
  };

  const request = (asked: HostRequest): Promise<HostResponse> => {
    if (asked.op !== "board") return Promise.resolve({ kind: "ok" });
    calls.push(asked.call);
    return answer(asked.call, asked.project);
  };
  const state: LinkState = { kind: "connected", hostVersion: "test", since: 1 };
  const link: Link = { state: () => state, onState: () => () => undefined, onEvent: () => () => undefined, request };
  const bridge: Bridge = link;
  const of = <Name extends MemoryCall>(name: Name) => calls.filter((one): one is Extract<BoardCall, { call: Name }> => one.call === name);
  return {
    link,
    bridge,
    memory,
    refuse: (call: MemoryCall, why: string | undefined) => {
      if (why === undefined) delete refusals[call];
      else refusals[call] = why;
    },
    /** Holds each search from now on; the returned function lets go the one asked at `at`, or every one and holds no more. */
    hold: () => {
      const waiting: Array<() => void> = [];
      held = waiting;
      return (at?: number) => {
        if (at === undefined) {
          held = null;
          for (const go of waiting.splice(0)) go();
        } else {
          waiting[at]?.();
        }
      };
    },
    searches: () => of("memorySearch"),
    saves: () => of("memorySave"),
    withdrawals: () => of("memoryWithdraw"),
  };
}

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
});

const settle = async (ms = 0) => {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, ms));
  });
};

async function mount(element: React.ReactElement): Promise<HTMLElement> {
  const page = document.createElement("div");
  document.body.append(page);
  root = createRoot(page);
  act(() => root?.render(element));
  await settle();
  await settle();
  return page;
}

/** A project's Main, a thread named apart, and the one being looked at. */
const THREADS: ProjectView[] = [["pantry", "Pantry"], ["pantry-billing", "Billing"], ["p", "reminders"]].map(([slug, name]) => ({
  slug: slug!, name: name!, dir: "/work/pantry", description: null, paused: false, workspace: { id: 1, name: "Pantry" }, storeId: 1,
}));

/** The dialog alone, over a host's one project. */
const open = (host: ReturnType<typeof makeHost>, props: { archived?: boolean; change?: number; projects?: ProjectView[] } = {}) =>
  mount(<ProjectMemoryDialog bridge={host.bridge} projectSlug="p" projectName="Proj" projects={props.projects} change={props.change ?? 1} archived={props.archived} onClose={() => undefined} />);

const handles = (scope: ParentNode) => [...scope.querySelectorAll(".memory-entry")].map((one) => one.getAttribute("data-handle"));
const entry = (scope: ParentNode, handle: string) => scope.querySelector<HTMLElement>(`.memory-entry[data-handle='${handle}']`);
const button = (scope: ParentNode, words: string) => [...scope.querySelectorAll<HTMLButtonElement>("button")].find((one) => one.textContent?.trim() === words);
const heading = (page: ParentNode) => page.querySelector(".project-memory-of")?.textContent;
const kindSelect = (page: ParentNode) => page.querySelector<HTMLSelectElement>("select[aria-label='Filter by kind']");
const topicSelect = (page: ParentNode) => page.querySelector<HTMLSelectElement>("select[aria-label='Filter by topic']");
const searchBox = (page: ParentNode) => page.querySelector<HTMLInputElement>("input[type='search']");
const historyBox = (page: ParentNode) => page.querySelector<HTMLInputElement>(".project-memory-history input");
const form = (page: ParentNode) => page.querySelector<HTMLFormElement>("form.memory-save");
/** The form's list under the label that starts with `label`. */
const field = (page: ParentNode, label: string) =>
  [...(form(page)?.querySelectorAll("label") ?? [])].find((one) => one.textContent?.startsWith(label))?.querySelector<HTMLSelectElement | HTMLInputElement>("select, input") ?? null;
const alerts = (scope: ParentNode) => [...scope.querySelectorAll("[role='alert']")].map((one) => one.textContent);

async function press(target: HTMLElement | null | undefined) {
  if (!target) throw new Error("nothing to press");
  await act(async () => target.click());
  await settle();
}

async function fill(target: HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement | null, value: string) {
  if (!target) throw new Error("nothing to fill");
  const kind = target instanceof HTMLSelectElement ? HTMLSelectElement : target instanceof HTMLTextAreaElement ? HTMLTextAreaElement : HTMLInputElement;
  act(() => {
    Object.getOwnPropertyDescriptor(kind.prototype, "value")?.set?.call(target, value);
    target.dispatchEvent(new Event(target instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
  });
  await settle();
}

/** Types into the search and asks at once, as Enter does. */
async function search(page: ParentNode, words: string) {
  await fill(searchBox(page), words);
  act(() => {
    searchBox(page)?.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
  });
  await settle();
}

// --- Words and measures ------------------------------------------------------------------------

describe("how project memory is worded and measured", () => {
  it("counts a summary as the host keeps it: whitespace runs as one space, in UTF-8 bytes", () => {
    expect(normalizeSummary("  one \n\n two\tthree  ")).toBe("one two three");
    expect(summaryBytes("")).toBe(0);
    expect(summaryBytes("   \n ")).toBe(0);
    expect(summaryBytes("  a \n b  ")).toBe(3);
    expect(summaryBytes("é")).toBe(2);
    expect(summaryBytes("日本")).toBe(6);
    expect(summaryBytes("🙂")).toBe(4);
    expect(summaryBytes("é".repeat(512))).toBe(1024);
  });

  it("reads a handle as the board writes it, and nothing else as one", () => {
    expect(memoryHandleOf("M-12")).toBe("M-12");
    expect(memoryHandleOf(" m-7 ")).toBe("M-7");
    expect(memoryHandleOf("M012")).toBe("M-12");
    for (const not of ["", "12", "M-0", "M-", "T-3", "M-1 x", "M-1.5"]) {
      expect(memoryHandleOf(not)).toBeNull();
    }
  });

  it("calls an observed basis the author's own, and never the host's", () => {
    expect(MEMORY_BASIS_LABELS).toEqual({ reported: "reported", observed: "author observed" });
    const every = [MEMORY_KIND_LABELS, MEMORY_BASIS_LABELS, MEMORY_VERDICT_LABELS, MEMORY_ATTEMPT_LABELS, MEMORY_LIMITATION_LABELS].flatMap((labels) => Object.values(labels));
    expect(every.join(" ")).not.toMatch(/verified|host/i);
  });

  it("names every reason an entry is no longer current, the weightiest first", () => {
    expect(retirementsOf(rec(1))).toEqual([]);
    expect(retirementsOf(rec(1, { supersededBy: "M-2" }))).toEqual(["superseded"]);
    expect(retirementsOf(rec(1, { sourceCancelled: true, withdrawnAtMs: 5 }))).toEqual(["withdrawn", "cancelled"]);
    expect(retirementsOf(rec(1, { sourceCancelled: false }))).toEqual([]);
  });
});

// --- The top bar -------------------------------------------------------------------------------

describe("Specs and Memory on the top bar", () => {
  const bar = (page: ParentNode) => page.querySelector(".command-bar")!;

  it("sit side by side between Team inbox and Routines, and each opens its dialog", async () => {
    const host = makeHost();
    const page = await mount(<App link={host.link} />);
    const words = [...bar(page).querySelectorAll("button")].map((one) => one.textContent?.trim());
    expect(words.slice(words.indexOf("Team inbox"))).toEqual(["Team inbox", "Specs", "Memory", "Routines", "Settings", "New project", ""]);
    expect(words).not.toContain("Project specs");
    for (const name of ["Specs", "Memory"]) {
      expect(button(bar(page), name)?.className).toBe("quiet-button");
      expect(button(bar(page), name)?.disabled).toBe(false);
    }

    await press(button(bar(page), "Specs"));
    expect(page.querySelector("dialog h2")?.textContent).toBe("Specs");
    expect(page.querySelector(".specs-of")?.textContent).toBe("Proj");
    await press(button(page.querySelector("dialog")!, "Close"));
    expect(page.querySelector("dialog")).toBeNull();

    expect(host.searches()).toHaveLength(0);
    await press(button(bar(page), "Memory"));
    const dialog = page.querySelector("dialog")!;
    expect(dialog.getAttribute("aria-labelledby")).toBe("project-memory-title");
    expect(dialog.querySelector("h2")?.textContent).toBe("Memory");
    expect(heading(dialog)).toBe("Proj · 4 entries");
    expect(handles(dialog)).toEqual(["M-6", "M-4", "M-3", "M-2"]);
    await press(button(dialog, "Close"));
    expect(page.querySelector("dialog")).toBeNull();
  });

  it("keep the bar on one row with Routines visible down to the desktop minimum of 960px", async () => {
    const page = await mount(<App link={makeHost().link} />);
    expect(bar(page).querySelector(".brand .brand-name")?.textContent).toBe("ConsensFlow");
    const sheet = readFileSync(resolve(dirname(fileURLToPath(import.meta.url)), "../styles/shell.css"), "utf8").replace(/\s+/g, " ");
    expect(sheet).toContain("@media (min-width: 761px) and (max-width: 1500px) { .command-bar { gap: 8px; } .brand-name { display: none; } }");
    expect(sheet).toContain('@media (min-width: 761px) and (max-width: 1320px) { .machine-os, .machine-status[data-tone="ok"] { display: none; } }');
    expect(sheet).toContain("@media (min-width: 761px) and (max-width: 1180px) { .command-bar { gap: 6px; padding-inline: 12px; } .command-bar > :is(.quiet-button, .primary-button) { padding-inline: 9px; } }");
    expect(sheet).toContain("@media (min-width: 761px) and (max-width: 959px) { .bar-routines .icon { display: block; } .bar-routines-name { display: none; } }");
    expect(sheet).toContain("@media (min-width: 761px) and (max-width: 1040px) { .command-bar > :is(.quiet-button, .primary-button) { padding-inline: 7px; } }");
    // Cut short, and never to nothing.
    expect(sheet).toMatch(/\.session-id h1 \{[^}]*min-width: 4ch;[^}]*overflow: hidden; text-overflow: ellipsis; \}/);
  });

  it("are not to be pressed while no project is shown", async () => {
    const page = await mount(<App link={makeHost({ projects: [] }).link} />);
    expect(page.querySelector(".command-bar h1")?.textContent).toBe("No project");
    expect(button(bar(page), "Specs")?.disabled).toBe(true);
    expect(button(bar(page), "Memory")?.disabled).toBe(true);
  });

  it("open an archived project's memory to be read only", async () => {
    const host = makeHost({ projects: [{ slug: "p", name: "Proj", dir: "/p", description: null, paused: true, archived: true }] });
    const page = await mount(<App link={host.link} />);
    await press(button(bar(page), "Memory"));
    const dialog = page.querySelector("dialog")!;
    expect(dialog.querySelector("[role='note']")?.textContent).toContain("This thread is archived");
    expect(handles(dialog)).toHaveLength(4);
    expect(button(dialog, "+ Save entry")).toBeUndefined();
  });
});

// --- Reading -----------------------------------------------------------------------------------

describe("the Memory dialog, read", () => {
  it("asks for the current entries, as many as the host gives at once, and marks nothing", async () => {
    const host = makeHost();
    const page = await open(host);
    expect(host.searches()).toEqual([{ call: "memorySearch", limit: MEMORY_SEARCH_LIMIT }]);
    expect(MEMORY_SEARCH_LIMIT).toBe(20);
    expect(host.saves()).toHaveLength(0);
    expect(host.withdrawals()).toHaveLength(0);
    expect(heading(page)).toBe("Proj · 4 entries");
    expect(handles(page)).toEqual(["M-6", "M-4", "M-3", "M-2"]);
    expect(document.activeElement).toBe(searchBox(page));
  });

  it("shows each entry's handle, kind, topic and outcome, its words, and who saved it on what grounds", async () => {
    const page = await open(makeHost());
    const chips = (handle: string) => [...entry(page, handle)!.querySelectorAll(".memory-chip")].map((one) => one.textContent);
    const meta = (handle: string) => [...entry(page, handle)!.querySelectorAll(".memory-entry-meta > *")].map((one) => one.textContent);

    expect(entry(page, "M-2")?.querySelector(".memory-entry-handle")?.textContent).toBe("M-2");
    expect(chips("M-2")).toEqual(["Verification", "Test", "Pass"]);
    expect(entry(page, "M-2")?.querySelector(".memory-chip[data-verdict]")?.getAttribute("data-verdict")).toBe("pass");
    expect(entry(page, "M-2")?.querySelector(".memory-entry-summary")?.textContent).toBe("The list API answers as the page expects");
    expect(meta("M-2")).toEqual(["@w1 (worker)", "author observed", "T-2", "2026-12-18 09:02"]);
    expect(entry(page, "M-2")?.querySelector("time")?.getAttribute("datetime")).toBe("2026-12-18T09:02:00.000Z");

    expect(chips("M-3")).toEqual(["Attempt", "Change", "Failed"]);
    expect(meta("M-3")).toEqual(["@w2 (worker)", "author observed", "partial scope", "T-5", "2026-12-18 09:03"]);
    expect(meta("M-4")).toEqual(["@w2 (worker)", "reported", "scope unknown", "T-5", "2026-12-18 09:04"]);
    // The person's own, saved for the project and in place of an earlier one.
    expect(chips("M-6")).toEqual(["Decision", "Choice"]);
    expect(meta("M-6")).toEqual(["you", "author observed", "supersedes M-1", "2026-12-18 09:06"]);

    expect(page.querySelectorAll(".memory-entry[data-status='current']")).toHaveLength(4);
    expect(page.querySelector(".memory-entry-retired")).toBeNull();
    expect(page.textContent).not.toMatch(/host verified|verified/i);
  });

  it("says which thread an entry came from where it is another's, as the memory is the project's", async () => {
    const memory = [
      rec(1, { originThread: "Billing", sourceTaskId: "T-3" }),
      rec(2, { sourceTaskId: "T-3" }),
      rec(3, { originThread: "Pantry" }),
      rec(4, { originThread: "Removed since" }),
    ];
    const page = await open(makeHost({ memory }), { projects: THREADS });
    const meta = (handle: string) => [...entry(page, handle)!.querySelectorAll(".memory-entry-meta > *")].map((one) => one.textContent);
    expect(meta("M-1")).toEqual(["@w1 (worker)", "author observed", "from Billing", "T-3", "2026-12-18 09:01"]);
    expect(meta("M-2")).toEqual(["@w1 (worker)", "author observed", "T-3", "2026-12-18 09:02"]);
    expect(meta("M-3")).toEqual(["@w1 (worker)", "author observed", "from Main", "2026-12-18 09:03"]);
    expect(meta("M-4")).toContain("from Removed since");
    expect(page.querySelector(".dialog-help")?.textContent).toContain("for this project in their own words");
  });

  it("shows an entry's words as plain text, whatever they hold", async () => {
    const markup = '<img src=x onerror="alert(1)"><b>bold</b> <script>alert(2)</script> [link](javascript:alert(3))';
    const { summary: _, ...wordless } = rec(2);
    const page = await open(makeHost({ memory: [rec(1, { summary: markup, author: "<i>w1</i>" }), wordless] }));
    const shown = entry(page, "M-1")!;
    expect(shown.querySelector(".memory-entry-summary")?.textContent).toBe(markup);
    expect(shown.querySelector("img, b, script, a, i")).toBeNull();
    expect(shown.querySelector(".memory-entry-meta")?.textContent).toContain("@<i>w1</i> (worker)");
    // Saved with no words: said so, quietly.
    expect(entry(page, "M-2")?.querySelector(".memory-entry-summary")?.getAttribute("data-empty")).toBe("true");
  });

  it("says when the host gave only the first of more, with no older page to ask for", async () => {
    const page = await open(makeHost({ memory: Array.from({ length: 25 }, (_, at) => rec(at + 1)) }));
    expect(handles(page)).toHaveLength(20);
    expect(handles(page)[0]).toBe("M-25");
    expect(heading(page)).toBe("Proj · 20 of 25 entries");
    expect(page.querySelector(".project-memory-more")?.textContent).toBe("These are the first 20 of 25, best match and newest first. Narrow the search to reach the others.");
    expect(button(page, "Load older")).toBeUndefined();
  });

  it("tells an empty memory from one whose entries are no longer current, and from a search with no match", async () => {
    const empty = await open(makeHost({ memory: [] }));
    expect(heading(empty)).toBe("Proj · 0 entries");
    expect(empty.querySelector(".project-memory-empty-title")?.textContent).toBe("No current memory entries");
    expect(empty.querySelector(".project-memory-empty")?.textContent).toContain("you can save an entry of your own");
    expect(empty.querySelector(".project-memory-empty")?.textContent).toContain("under Show history");
    expect(button(empty, "Clear filters")).toBeUndefined();
    // With history asked for there is nothing set aside either: none yet.
    await press(historyBox(empty));
    expect(empty.querySelector(".project-memory-empty-title")?.textContent).toBe("No memory entries yet");
    expect(empty.querySelector(".project-memory-empty")?.textContent).not.toContain("under Show history");
    act(() => root?.unmount());

    const host = makeHost();
    const page = await open(host);
    await search(page, "nothing-says-this");
    expect(handles(page)).toEqual([]);
    expect(heading(page)).toBe("Proj · 0 entries");
    expect(page.querySelector(".project-memory-empty")?.textContent).toContain("No entries match this search.");
    expect(page.querySelector(".project-memory-empty-title")).toBeNull();
    await press(button(page, "Clear filters"));
    expect(searchBox(page)?.value).toBe("");
    expect(handles(page)).toHaveLength(4);
    expect(host.searches().at(-1)).toEqual({ call: "memorySearch", limit: 20 });
  });

  it("says why the memory could not be read, and reads it again on Refresh", async () => {
    const host = makeHost();
    host.refuse("memorySearch", "the board is busy");
    const page = await open(host);
    expect(alerts(page)).toEqual(["Could not read this thread's memory: the board is busy"]);
    expect(handles(page)).toEqual([]);
    expect(page.querySelector(".project-memory-empty")).toBeNull();
    expect(heading(page)).toBe("Proj");

    host.refuse("memorySearch", undefined);
    await press(button(page, "Refresh"));
    expect(alerts(page)).toEqual([]);
    expect(handles(page)).toHaveLength(4);
    expect(host.searches()).toHaveLength(2);
  });

  it("reads again when the board changes, keeping what is shown until the answer comes", async () => {
    const host = makeHost();
    const page = await open(host);
    expect(host.searches()).toHaveLength(1);
    host.memory.push(rec(8, { summary: "Saved by the team since" }));
    const letGo = host.hold();
    act(() => root?.render(<ProjectMemoryDialog bridge={host.bridge} projectSlug="p" projectName="Proj" change={2} onClose={() => undefined} />));
    await settle();
    expect(host.searches()).toHaveLength(2);
    expect(handles(page)).toHaveLength(4);
    expect(page.querySelector(".project-memory-list")?.getAttribute("aria-busy")).toBe("true");
    expect(button(page, "Refresh")?.disabled).toBe(true);
    letGo();
    await settle();
    expect(handles(page)[0]).toBe("M-8");
    expect(page.querySelector(".project-memory-list")?.getAttribute("aria-busy")).toBe("false");
  });
});

// --- Narrowing ---------------------------------------------------------------------------------

describe("the Memory dialog, narrowed", () => {
  it("searches at Enter at once, and by itself once the typing rests", async () => {
    const host = makeHost();
    const page = await open(host);
    await search(page, "  rounding ");
    expect(host.searches().at(-1)).toEqual({ call: "memorySearch", query: "rounding", limit: 20 });
    expect(handles(page)).toEqual(["M-3"]);
    expect(heading(page)).toBe("Proj · 1 entry");

    const before = host.searches().length;
    await fill(searchBox(page), "quantities");
    // Not yet: the typing may go on.
    expect(host.searches()).toHaveLength(before);
    await settle(320);
    expect(host.searches().slice(before)).toEqual([{ call: "memorySearch", query: "quantities", limit: 20 }]);
    expect(handles(page)).toEqual(["M-4"]);
  });

  it("filters by kind and by topic on the host, lighting the filter that narrows", async () => {
    const host = makeHost();
    const page = await open(host);
    expect([...kindSelect(page)!.options].map((one) => one.textContent)).toEqual(["All kinds", "Decision", "Finding", "Attempt", "Verification"]);
    expect([...topicSelect(page)!.options].map((one) => one.value)).toEqual(["all", ...MEMORY_TOPICS]);
    expect(MEMORY_TOPICS).toEqual(["requirement", "choice", "change", "risk", "test", "gap"]);

    await fill(kindSelect(page), "verification");
    expect(host.searches().at(-1)).toEqual({ call: "memorySearch", kind: "verification", limit: 20 });
    expect(handles(page)).toEqual(["M-2"]);
    expect(kindSelect(page)?.getAttribute("data-active")).toBe("true");
    expect(topicSelect(page)?.getAttribute("data-active")).toBeNull();

    await fill(kindSelect(page), "all");
    await fill(topicSelect(page), "risk");
    expect(host.searches().at(-1)).toEqual({ call: "memorySearch", topic: "risk", limit: 20 });
    expect(handles(page)).toEqual(["M-4"]);

    await fill(kindSelect(page), "decision");
    expect(host.searches().at(-1)).toEqual({ call: "memorySearch", kind: "decision", topic: "risk", limit: 20 });
    expect(handles(page)).toEqual([]);
    await press(button(page, "Clear filters"));
    expect(kindSelect(page)?.value).toBe("all");
    expect(topicSelect(page)?.value).toBe("all");
    expect(handles(page)).toHaveLength(4);
  });

  it("shows history on asking: what was superseded, withdrawn, or found by a cancelled task, each marked and none to be withdrawn", async () => {
    const host = makeHost();
    const page = await open(host);
    await press(historyBox(page));
    expect(host.searches().at(-1)).toEqual({ call: "memorySearch", history: true, limit: 20 });
    expect(handles(page)).toEqual(["M-7", "M-6", "M-5", "M-4", "M-3", "M-2", "M-1"]);
    expect(heading(page)).toBe("Proj · 7 entries");

    const retired = (handle: string) => [...entry(page, handle)!.querySelectorAll(".memory-entry-retired")].map((one) => [one.textContent, one.getAttribute("title")]);
    expect(retired("M-1")).toEqual([["Superseded by M-6", "M-6 by you takes its place"]]);
    expect(retired("M-5")).toEqual([["Withdrawn", "Withdrawn by @chief (chief), 2026-12-18 09:09 UTC"]]);
    expect(retired("M-7")).toEqual([["Source task cancelled", "T-9 was cancelled after this was saved"]]);
    expect(retired("M-6")).toEqual([]);
    expect(["M-1", "M-5", "M-7", "M-6"].map((handle) => entry(page, handle)?.getAttribute("data-status"))).toEqual(["superseded", "withdrawn", "cancelled", "current"]);
    for (const handle of ["M-1", "M-5", "M-7"]) {
      expect(button(entry(page, handle)!, "Withdraw")).toBeUndefined();
    }
    expect(button(entry(page, "M-6")!, "Withdraw")).toBeDefined();

    // History stays asked for as the other filters are cleared.
    await fill(kindSelect(page), "attempt");
    await search(page, "nothing-says-this");
    await press(button(page, "Clear filters"));
    expect(host.searches().at(-1)).toEqual({ call: "memorySearch", history: true, limit: 20 });
    expect(historyBox(page)?.checked).toBe(true);
  });

  it("shows the answer to the last question only, whichever comes first", async () => {
    const host = makeHost();
    const page = await open(host);
    const letGo = host.hold();
    await fill(kindSelect(page), "attempt");
    await fill(kindSelect(page), "verification");
    // The later question is answered first, then the earlier one: it lands nowhere.
    letGo(1);
    await settle();
    expect(handles(page)).toEqual(["M-2"]);
    letGo(0);
    await settle();
    expect(handles(page)).toEqual(["M-2"]);
    expect(kindSelect(page)?.value).toBe("verification");
    letGo();
  });
});

// --- Saving ------------------------------------------------------------------------------------

describe("the Memory dialog, saving an entry", () => {
  const openForm = async (host = makeHost()) => {
    const page = await open(host);
    await press(button(page, "+ Save entry"));
    return { host, page };
  };
  const words = (page: ParentNode) => form(page)!.querySelector("textarea");
  const counter = (page: ParentNode) => form(page)!.querySelector(".memory-save-count");
  const save = (page: ParentNode) => press(button(form(page)!, "Save entry"));

  it("opens under its button and closes again, with the words to write first", async () => {
    const page = await open(makeHost());
    const toggle = button(page, "+ Save entry")!;
    expect(toggle.className).toBe("primary-button");
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(form(page)).toBeNull();

    await press(toggle);
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    expect(form(page)?.id).toBe(toggle.getAttribute("aria-controls"));
    expect(document.activeElement).toBe(words(page));
    expect(counter(page)?.textContent).toBe("0 / 1,024 bytes");
    expect([...form(page)!.querySelectorAll("label")].map((one) => one.firstChild?.textContent)).toEqual(["What to remember", "Kind", "Topic", "Basis", "Limitation", "Supersedes (optional)"]);
    expect(field(page, "Basis")?.value).toBe("reported");
    expect([...(field(page, "Basis") as HTMLSelectElement).options].map((one) => one.textContent)).toEqual(["reported", "author observed"]);
    expect(field(page, "Limitation")?.value).toBe("unknown");

    await press(button(form(page)!, "Cancel"));
    expect(form(page)).toBeNull();
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
  });

  it("asks for words, and counts them in UTF-8 bytes as the host keeps them, up to 1,024", async () => {
    const { host, page } = await openForm();
    await save(page);
    expect(alerts(form(page)!)).toEqual(["Write what to remember."]);
    expect(words(page)?.getAttribute("aria-invalid")).toBe("true");

    // Whitespace alone is no words; runs of it count as one space.
    await fill(words(page), "  \n ");
    await save(page);
    expect(alerts(form(page)!)).toEqual(["Write what to remember."]);
    await fill(words(page), " a \n\n b ");
    expect(counter(page)?.textContent).toBe("3 / 1,024 bytes");

    // 512 two-byte letters fit exactly; one more is two bytes over, though only 513 letters long.
    await fill(words(page), "é".repeat(512));
    expect(counter(page)?.textContent).toBe("1,024 / 1,024 bytes");
    expect(counter(page)?.getAttribute("data-over")).toBeNull();
    await fill(words(page), "é".repeat(513));
    expect(counter(page)?.textContent).toBe("1,026 / 1,024 bytes");
    expect(counter(page)?.getAttribute("data-over")).toBe("true");
    await save(page);
    expect(alerts(form(page)!)).toEqual(["Too long by 2 bytes."]);
    expect(host.saves()).toHaveLength(0);

    await fill(words(page), "é".repeat(512));
    await save(page);
    expect(host.saves()).toHaveLength(1);
    expect(host.saves()[0]?.summary).toBe("é".repeat(512));
  });

  it("saves a decision as filed, closes, and shows it in the list read anew", async () => {
    const { host, page } = await openForm();
    await fill(words(page), "  Reminders are sent \n the evening before  ");
    await fill(field(page, "Topic"), "requirement");
    await fill(field(page, "Basis"), "observed");
    await fill(field(page, "Limitation"), "none_stated");
    const before = host.searches().length;
    await save(page);

    expect(host.saves()).toEqual([
      { call: "memorySave", kind: "decision", topic: "requirement", summary: "Reminders are sent the evening before", basis: "observed", limitation: "none_stated" },
    ]);
    expect(form(page)).toBeNull();
    expect(page.querySelector("[role='status']")?.textContent).toBe("Saved M-8.");
    expect(host.searches()).toHaveLength(before + 1);
    expect(handles(page)[0]).toBe("M-8");
    expect(entry(page, "M-8")?.querySelector(".memory-entry-summary")?.textContent).toBe("Reminders are sent the evening before");
    expect(heading(page)).toBe("Proj · 5 entries");

    // What was said of the save goes with the view it was said under.
    await fill(kindSelect(page), "finding");
    expect(page.querySelector("[role='status']")).toBeNull();
  });

  it("asks a verification for its verdict and an attempt for how it went, and sends neither with another kind", async () => {
    const { host, page } = await openForm();
    await fill(words(page), "Checked on a clean database");
    expect(field(page, "Verdict")).toBeNull();
    expect(field(page, "How it went")).toBeNull();

    await fill(field(page, "Kind"), "verification");
    expect([...(field(page, "Verdict") as HTMLSelectElement).options].map((one) => one.textContent)).toEqual(["Choose a verdict…", "Pass", "Fail", "Inconclusive", "Not run"]);
    await save(page);
    expect(alerts(form(page)!)).toEqual(["A verification says how it came out."]);
    expect(field(page, "Verdict")?.getAttribute("aria-invalid")).toBe("true");
    expect(host.saves()).toHaveLength(0);

    // An attempt asks its own question, and the verdict chosen for a verification is not its answer.
    await fill(field(page, "Verdict"), "fail");
    await fill(field(page, "Kind"), "attempt");
    expect(field(page, "Verdict")).toBeNull();
    await save(page);
    expect(alerts(form(page)!)).toEqual(["An attempt says how it went."]);
    expect(host.saves()).toHaveLength(0);

    await fill(field(page, "How it went"), "succeeded");
    await fill(field(page, "Kind"), "finding");
    await save(page);
    expect(host.saves()).toEqual([{ call: "memorySave", kind: "finding", topic: "choice", summary: "Checked on a clean database", basis: "reported", limitation: "unknown" }]);

    await press(button(page, "+ Save entry"));
    await fill(words(page), "It held");
    await fill(field(page, "Kind"), "verification");
    await fill(field(page, "Topic"), "test");
    await fill(field(page, "Verdict"), "not_run");
    await save(page);
    expect(host.saves()[1]).toEqual({ call: "memorySave", kind: "verification", topic: "test", summary: "It held", basis: "reported", limitation: "unknown", verdict: "not_run" });

    await press(button(page, "+ Save entry"));
    await fill(words(page), "It did not hold");
    await fill(field(page, "Kind"), "attempt");
    await fill(field(page, "How it went"), "failed");
    await save(page);
    expect(host.saves()[2]).toEqual({ call: "memorySave", kind: "attempt", topic: "choice", summary: "It did not hold", basis: "reported", limitation: "unknown", attempt: "failed" });
    expect([...entry(page, "M-10")!.querySelectorAll(".memory-chip")].map((one) => one.textContent)).toEqual(["Attempt", "Choice", "Failed"]);
  });

  it("takes the entry to supersede by its handle only", async () => {
    const { host, page } = await openForm();
    await fill(words(page), "Push first, then email");
    await fill(field(page, "Supersedes"), "the email one");
    await save(page);
    expect(alerts(form(page)!)).toEqual(["Name an entry by its handle, as in M-12."]);
    expect(host.saves()).toHaveLength(0);

    await fill(field(page, "Supersedes"), " m-6 ");
    await save(page);
    expect(host.saves()).toEqual([{ call: "memorySave", kind: "decision", topic: "choice", summary: "Push first, then email", basis: "reported", limitation: "unknown", supersedes: "M-6" }]);
  });

  it("says what the board refused and keeps what was written", async () => {
    const { host, page } = await openForm();
    host.refuse("memorySave", "memory summary was rejected because it appears to contain credentials or secret material (omitted from error)");
    await fill(words(page), "token = abc");
    const before = host.searches().length;
    await save(page);
    expect(alerts(form(page)!)).toEqual(["Could not save the entry: memory summary was rejected because it appears to contain credentials or secret material (omitted from error)"]);
    expect(words(page)?.value).toBe("token = abc");
    expect(button(form(page)!, "Save entry")?.disabled).toBe(false);
    expect(host.searches()).toHaveLength(before);
    expect(page.querySelector("[role='status']")).toBeNull();

    host.refuse("memorySave", undefined);
    await fill(words(page), "The token is kept in the keychain");
    await save(page);
    expect(form(page)).toBeNull();
    expect(page.querySelector("[role='status']")?.textContent).toBe("Saved M-8.");
  });
});

// --- Withdrawing -------------------------------------------------------------------------------

describe("the Memory dialog, withdrawing an entry", () => {
  const withdrawOf = (page: ParentNode, handle: string) => entry(page, handle)!.querySelector<HTMLButtonElement>("button.memory-entry-withdraw");
  const confirmOf = (page: ParentNode, handle: string) => entry(page, handle)!.querySelector<HTMLElement>(".memory-entry-confirm");

  it("asks in the entry's own row before it withdraws, and Cancel changes nothing", async () => {
    const host = makeHost();
    const page = await open(host);
    expect(handles(page).map((handle) => withdrawOf(page, handle!)?.getAttribute("aria-label"))).toEqual(["Withdraw M-6", "Withdraw M-4", "Withdraw M-3", "Withdraw M-2"]);
    expect(confirmOf(page, "M-3")).toBeNull();

    await press(withdrawOf(page, "M-3"));
    expect(withdrawOf(page, "M-3")?.getAttribute("aria-expanded")).toBe("true");
    expect(confirmOf(page, "M-3")?.getAttribute("aria-label")).toBe("Confirm withdrawing M-3");
    expect(confirmOf(page, "M-3")?.id).toBe(withdrawOf(page, "M-3")?.getAttribute("aria-controls"));
    expect(confirmOf(page, "M-3")?.textContent).toContain("Withdraw M-3? It leaves the team's search and stays under Show history.");
    expect(confirmOf(page, "M-2")).toBeNull();
    expect(host.withdrawals()).toHaveLength(0);

    await press(button(confirmOf(page, "M-3")!, "Cancel"));
    expect(confirmOf(page, "M-3")).toBeNull();
    expect(document.activeElement).toBe(withdrawOf(page, "M-3"));
    expect(host.withdrawals()).toHaveLength(0);
    expect(handles(page)).toHaveLength(4);
  });

  it("withdraws on Yes, and the list read anew no longer shows it but under history", async () => {
    const host = makeHost();
    const page = await open(host);
    await press(withdrawOf(page, "M-3"));
    const before = host.searches().length;
    await press(button(confirmOf(page, "M-3")!, "Yes, withdraw"));

    expect(host.withdrawals()).toEqual([{ call: "memoryWithdraw", handle: "M-3" }]);
    expect(host.searches()).toHaveLength(before + 1);
    expect(handles(page)).toEqual(["M-6", "M-4", "M-2"]);
    expect(page.querySelector("[role='status']")?.textContent).toBe("Withdrew M-3.");
    expect(heading(page)).toBe("Proj · 3 entries");

    await press(historyBox(page));
    expect(entry(page, "M-3")?.getAttribute("data-status")).toBe("withdrawn");
    expect(entry(page, "M-3")?.querySelector(".memory-entry-retired")?.getAttribute("title")).toBe("Withdrawn by you, 2026-12-18 09:00 UTC");
    expect(withdrawOf(page, "M-3")).toBeNull();
    expect(confirmOf(page, "M-3")).toBeNull();
  });

  it("drops the question with the entry it withdrew while history is shown", async () => {
    const host = makeHost();
    const page = await open(host);
    await press(historyBox(page));
    await press(withdrawOf(page, "M-2"));
    await press(button(confirmOf(page, "M-2")!, "Yes, withdraw"));
    expect(entry(page, "M-2")?.getAttribute("data-status")).toBe("withdrawn");
    expect(withdrawOf(page, "M-2")).toBeNull();
    expect(confirmOf(page, "M-2")).toBeNull();
    expect(handles(page)).toHaveLength(7);
  });

  it("says in the row why the board would not withdraw it, and lets it be tried again", async () => {
    const host = makeHost();
    host.refuse("memoryWithdraw", "this memory record has already been superseded");
    const page = await open(host);
    await press(withdrawOf(page, "M-4"));
    const before = host.searches().length;
    await press(button(confirmOf(page, "M-4")!, "Yes, withdraw"));
    expect(alerts(entry(page, "M-4")!)).toEqual(["Could not withdraw M-4: this memory record has already been superseded"]);
    expect(host.searches()).toHaveLength(before);
    expect(handles(page)).toHaveLength(4);
    expect(page.querySelector("[role='status']")).toBeNull();
    expect(button(confirmOf(page, "M-4")!, "Yes, withdraw")?.disabled).toBe(false);

    host.refuse("memoryWithdraw", undefined);
    await press(button(confirmOf(page, "M-4")!, "Yes, withdraw"));
    expect(host.withdrawals()).toHaveLength(2);
    expect(handles(page)).toEqual(["M-6", "M-3", "M-2"]);
  });
});

// --- An archived project -----------------------------------------------------------------------

describe("an archived project's memory", () => {
  it("is read and searched, with nothing to save or withdraw", async () => {
    const host = makeHost();
    const page = await open(host, { archived: true });
    expect(page.querySelector("[role='note']")?.textContent).toBe("This thread is archived. Its memory is read-only until the thread is restored.");
    expect(handles(page)).toHaveLength(4);
    expect(button(page, "+ Save entry")).toBeUndefined();
    expect(form(page)).toBeNull();
    expect(page.querySelector(".memory-entry-withdraw")).toBeNull();

    await search(page, "rounding");
    expect(handles(page)).toEqual(["M-3"]);
    await search(page, "");
    await press(historyBox(page));
    expect(handles(page)).toHaveLength(7);
    expect(page.querySelector(".memory-entry-withdraw")).toBeNull();
    expect(host.saves()).toHaveLength(0);
    expect(host.withdrawals()).toHaveLength(0);

    // Nothing of its own to offer where there is none either.
    act(() => root?.unmount());
    const none = await open(makeHost({ memory: [] }), { archived: true });
    expect(none.querySelector(".project-memory-empty")?.textContent).not.toContain("you can save");
  });
});

// --- The preview's made-up host ----------------------------------------------------------------

describe("the standalone preview's made-up host", () => {
  const project = FIXTURE_BOARD.project.slug;
  const ask = async (link: Link, call: BoardCall, of = project) => link.request({ op: "board", member: null, project: of, call, session: null });
  const found = async (link: Link, call: Omit<SearchCall, "call"> = {}, of = project) => {
    const answer = await ask(link, { call: "memorySearch", limit: 20, ...call }, of);
    if (answer.kind !== "board" || answer.reply.reply !== "memorySearch") throw new Error("no memory");
    return { handles: answer.reply.hits.map((hit) => hit.record.handle), total: answer.reply.total_matched, truncated: answer.reply.truncated };
  };

  it("answers memorySearch with its board's current entries, newest first, and those set aside with history", async () => {
    const link = fixtureLink();
    expect(await found(link)).toEqual({ handles: ["M-8", "M-7", "M-4", "M-3", "M-2"], total: 5, truncated: false });
    expect((await found(link, { history: true })).handles).toEqual(["M-8", "M-7", "M-6", "M-5", "M-4", "M-3", "M-2", "M-1"]);
    expect((await found(link, { kind: "decision", topic: "requirement" })).handles).toEqual(["M-8"]);
    expect((await found(link, { query: "Quantities EMAIL" })).handles).toEqual(["M-7", "M-4", "M-3"]);
    expect(await found(link, { limit: 2 })).toEqual({ handles: ["M-8", "M-7"], total: 5, truncated: true });
    // Another project's memory is its own.
    expect((await found(link, { history: true }, "ledger")).handles).toEqual([]);
  });

  it("is one memory for the threads that share it, each told which entries are another's", async () => {
    const link = fixtureLink();
    await ask(link, { call: "memorySave", kind: "finding", topic: "gap", summary: "Nudges repeat" }, "pantry-reminders");
    const origins = async (of: string) => {
      const answer = await ask(link, { call: "memorySearch", limit: 2 }, of);
      if (answer.kind !== "board" || answer.reply.reply !== "memorySearch") throw new Error("no memory");
      return answer.reply.hits.map(({ record }) => [record.handle, record.originThread]);
    };
    expect(await origins("pantry")).toEqual([["M-9", "reminders"], ["M-8", undefined]]);
    expect(await origins("pantry-reminders")).toEqual([["M-9", undefined], ["M-8", "pantry"]]);
  });

  it("saves and withdraws as the person, and leaves an archived project's memory as it is", async () => {
    const link = fixtureLink();
    const saved = await ask(link, { call: "memorySave", kind: "decision", topic: "choice", summary: "Push only", supersedes: "M-7" });
    expect(saved).toMatchObject({ kind: "board", reply: { reply: "memorySaved", saved: { handle: "M-9", scope: "project", supersedes: "M-7" } } });
    expect((await found(link)).handles).toEqual(["M-9", "M-8", "M-4", "M-3", "M-2"]);

    expect(await ask(link, { call: "memoryWithdraw", handle: "M-4" })).toMatchObject({ kind: "board", reply: { reply: "memoryWithdrawn", withdrawn: { handle: "M-4", withdrawnByName: "you" } } });
    expect((await found(link)).handles).toEqual(["M-9", "M-8", "M-3", "M-2"]);
    // Set aside already: neither withdrawn nor superseded again.
    expect((await ask(link, { call: "memoryWithdraw", handle: "M-4" })).kind).toBe("error");
    expect((await ask(link, { call: "memorySave", kind: "finding", topic: "gap", supersedes: "M-7" })).kind).toBe("error");

    expect((await ask(link, { call: "memorySave", kind: "finding", topic: "gap", summary: "Nothing here" }, "attic")).kind).toBe("error");
    expect((await found(link, { history: true }, "attic")).handles).toEqual([]);
  });
});
