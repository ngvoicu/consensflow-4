// @vitest-environment jsdom
// CF3-style single-stream History viewer for Chief, Counsel, and Workers (`A2-17`).

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { HistoryItemView } from "../bindings/HistoryItemView";
import type { HostResponse } from "../bindings/HostResponse";
import type { MemberView } from "../bindings/MemberView";
import type { ProjectView } from "../bindings/ProjectView";
import type { Bridge } from "../host/bridge";
import { ChiefColumn } from "./ChiefColumn";
import { CounselColumn } from "./CounselColumn";
import { SafeMarkdown } from "./markdown";
import { HistoryDialog } from "./ProjectDialogs";
import { TerminalsColumn } from "./TerminalsColumn";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

const member = (name: string, over: Partial<MemberView> = {}): MemberView => ({
  name,
  role: "worker",
  harness: "pi",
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
  tier: over.role === "chief" || over.role === "counsel" ? null : "standard",
  terminals: [],
  ...over,
});
const chief = member("chief", { role: "chief", running: true, paneId: "pane-chief" });
const designer = member("d1", { role: "designer", tier: "standard", running: true, paneId: "pane-d1" });
const worker = member("w1");
const board = (members: MemberView[]): BoardView => ({
  project: { slug: "p", name: "p", dir: "/p", description: null, paused: false },
  members,
  tasks: [],
  unreadForYou: 0,
  defaultTeamDiffering: [],
  change: 1,
});

/** A project's Main, a thread named apart, and the one being looked at. */
const THREADS: ProjectView[] = [["pantry", "Pantry"], ["pantry-billing", "Billing"], ["p", "reminders"]].map(([slug, name]) => ({
  slug: slug!, name: name!, dir: "/work/pantry", description: null, paused: false, workspace: { id: 1, name: "Pantry" }, storeId: 1,
}));

const OLDER_ITEMS: HistoryItemView[] = [
  { id: "notice:0", kind: "notice", text: "Conversation started", meta: { taskId: "T-1", runsOn: "pi" } },
  { id: "said:1", kind: "prompt", text: "Initial task prompt", atMs: 1_700_000_000_000, meta: { from: "the person" } },
];

const NEWEST_ITEMS: HistoryItemView[] = [
  { id: "said:2", kind: "thinking", text: "Inspecting layout files carefully.", atMs: 1_700_000_060_000 },
  {
    id: "said:3",
    kind: "tool",
    text: "Read file_path: src/app.rs",
    atMs: 1_700_000_120_000,
    meta: { tool: "Read", detail: "file_path: src/app.rs" },
  },
  { id: "said:4", kind: "compaction", text: "**Summary:** kept core decisions.", atMs: 1_700_000_180_000 },
  {
    id: "said:5",
    kind: "text",
    text: "All **done** — see [docs](https://example.com/guide).",
    atMs: 1_700_000_240_000,
  },
];

function host() {
  const calls: BoardCall[] = [];
  const bridge: Bridge = {
    onEvent: () => () => undefined,
    request: async (request): Promise<HostResponse> => {
      if (request.op !== "board") {
        return { kind: "ok" };
      }
      calls.push(request.call);
      if (request.call.call === "history") {
        const { find, tools, before } = request.call;
        if (find) {
          return {
            kind: "board",
            reply: {
              reply: "history",
              text: "",
              page: 1,
              pages: 1,
              items: [{ id: "said:99", kind: "prompt", text: `call it ${find}.`, meta: { from: "the person" } }],
            },
          };
        }
        if (before === "said:2") {
          return {
            kind: "board",
            reply: {
              reply: "history",
              text: "",
              page: 1,
              pages: 1,
              // Include one duplicate id (`said:2`) intentionally to verify client deduplication.
              items: [...OLDER_ITEMS, NEWEST_ITEMS[0]!],
            },
          };
        }
        const filtered = tools ? NEWEST_ITEMS : NEWEST_ITEMS.filter((item) => item.kind !== "tool");
        return {
          kind: "board",
          reply: {
            reply: "history",
            text: "",
            page: 1,
            pages: 1,
            items: filtered,
            earlier: "said:2",
          },
        };
      }
      return { kind: "error", code: "refused", message: "not here" };
    },
  };
  return { bridge, calls };
}

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
});

const page = async (draw: () => React.ReactNode) => {
  const at = document.createElement("div");
  document.body.append(at);
  root = createRoot(at);
  await act(async () => root?.render(draw()));
  return at;
};

const button = (at: ParentNode, words: string) => {
  const found = [...at.querySelectorAll("button")].find(
    (one) => one.textContent === words || one.getAttribute("aria-label") === words,
  );
  if (!found) throw new Error(`no button ${words}`);
  return found;
};

const histories = (calls: BoardCall[]) => calls.filter((call) => call.call === "history");

describe("CF3-style History viewer (A2-17)", () => {
  it("shows a History button on Counsel, Chief, Designer, AND Worker cards", () => {
    const bridge: Bridge = { request: async () => ({ kind: "ok" }), onEvent: () => () => undefined };
    const counsel = member("counsel", { role: "counsel", running: true, paneId: "pane-counsel" });
    const drawn = new DOMParser().parseFromString(
      renderToStaticMarkup(
        <>
          <CounselColumn
            bridge={bridge}
            project="p"
            counsels={[counsel]}
            since={1}
            lit={null}
            collapsed={false}
            autoRailed={false}
            reveal={null}
            onToggle={() => undefined}
            onFocusColumn={() => undefined}
            onLit={() => undefined}
            onChanged={() => undefined}
          />
          <ChiefColumn
            bridge={bridge}
            project="p"
            chief={chief}
            since={1}
            lit={false}
            collapsed={false}
            autoRailed={false}
            foldsTo="left"
            reveal={null}
            onToggle={() => undefined}
            onFocusColumn={() => undefined}
            onLit={() => undefined}
            onChanged={() => undefined}
          />
          <TerminalsColumn
            bridge={bridge}
            board={board([chief, counsel, designer, worker])}
            shown={["d1", "w1"]}
            workers={[designer, worker]}
            open
            since={1}
            lit={null}
            collapsed={false}
            autoRailed={false}
            reveal={null}
            onToggle={() => undefined}
            onFocusColumn={() => undefined}
            onLit={() => undefined}
            onHide={() => undefined}
            onChanged={() => undefined}
          />
        </>,
      ),
      "text/html",
    );
    const has = (name: string) =>
      [...(drawn.querySelector(`.terminal-card[data-member='${name}']`)?.querySelectorAll("button") ?? [])].some(
        (one) => one.textContent === "History",
      );
    expect([has("counsel"), has("chief"), has("d1"), has("w1")]).toEqual([true, true, true, true]);
  });

  it("renders a single continuous stream, prepends earlier cursor pages without duplicates, and searches", async () => {
    const { bridge, calls } = host();
    const at = await page(() => <HistoryDialog bridge={bridge} project="p" member={designer} onClose={() => undefined} />);
    expect(at.querySelector("dialog.history-viewer")).not.toBeNull();
    expect(at.querySelector("#history-title")?.textContent).toBe("History");
    expect(at.querySelector(".history-member-badge")?.textContent).toBe("@d1");
    expect(histories(calls)).toEqual([
      { call: "history", of: "d1", page: null, find: null, tools: false, limit: 120 },
    ]);

    // Initial newest items (without tools) + earlier button at top
    const initialIds = [...at.querySelectorAll(".history-item")].map((el) => el.getAttribute("data-id"));
    expect(initialIds).toEqual(["said:2", "said:4", "said:5"]);
    expect(at.querySelector("details.history-thinking")).not.toBeNull();
    expect(at.querySelector("details.history-compaction")).not.toBeNull();

    // Load earlier history -> prepends notice:0 and said:1, deduplicating said:2
    await act(async () => button(at, "… earlier history, click to load").click());
    expect(histories(calls).at(-1)).toEqual({
      call: "history",
      of: "d1",
      page: null,
      find: null,
      tools: false,
      before: "said:2",
      limit: 120,
    });
    const combinedIds = [...at.querySelectorAll(".history-item")].map((el) => el.getAttribute("data-id"));
    expect(combinedIds).toEqual(["notice:0", "said:1", "said:2", "said:4", "said:5"]);
    expect(at.querySelector(".history-earlier")).toBeNull();

    // Search + clear
    const input = at.querySelector<HTMLInputElement>("[aria-label=\"Search d1's history\"]");
    if (!input) throw new Error("no search input");
    expect(input.maxLength).toBe(1000);
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(input, "quill");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => at.querySelector<HTMLFormElement>("form.history-search")?.requestSubmit());
    expect(histories(calls).at(-1)).toEqual({
      call: "history",
      of: "d1",
      page: null,
      find: "quill",
      tools: false,
      limit: 120,
    });
    expect(at.querySelector(".history-prompt-body")?.textContent).toBe("call it quill.");

    await act(async () => button(at, "Clear search").click());
    expect(histories(calls).at(-1)?.find).toBeNull();
  });

  it("toggles call-only Tool calls pill and renders parsed tool badge + detail", async () => {
    const { bridge, calls } = host();
    const at = await page(() => <HistoryDialog bridge={bridge} project="p" member={worker} onClose={() => undefined} />);
    const toggle = button(at, "Tool calls");
    expect(toggle.getAttribute("aria-pressed")).toBe("false");
    expect(at.querySelector(".history-item[data-kind='tool']")).toBeNull();

    await act(async () => toggle.click());
    expect(histories(calls).at(-1)).toEqual({
      call: "history",
      of: "w1",
      page: null,
      find: null,
      tools: true,
      limit: 120,
    });
    expect(toggle.getAttribute("aria-pressed")).toBe("true");
    expect(at.querySelector(".history-tool-name")?.textContent).toBe("Read");
    expect(at.querySelector(".history-tool-detail")?.textContent).toBe("file_path: src/app.rs");
  });

  it("renders a worker's continued (--after) tasks once per task section without duplicating replies", async () => {
    const continuedBridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (): Promise<HostResponse> => ({
        kind: "board",
        reply: {
          reply: "history",
          text: "",
          page: 1,
          pages: 1,
          items: [
            {
              id: "h-e-2000-1",
              kind: "notice",
              text: "── w1 (T-1) on pi, 2026-12-06 08:00 to 2026-12-06 08:01 ──",
              atMs: 1_700_000_001_000,
              meta: { taskId: "T-1", runsOn: "pi" },
            },
            {
              id: "s-10",
              kind: "text",
              text: "alpha-only-in-first-task",
              atMs: 1_700_000_001_500,
              meta: { from: "w1", taskId: "T-1" },
            },
            {
              id: "h-e-4000-2",
              kind: "notice",
              text: "── w1 (T-2) on pi, 2026-12-06 08:02 to 2026-12-06 08:03 ──",
              atMs: 1_700_000_003_000,
              meta: { taskId: "T-2", runsOn: "pi" },
            },
            {
              id: "s-20",
              kind: "text",
              text: "beta-only-in-second-task",
              atMs: 1_700_000_003_500,
              meta: { from: "w1", taskId: "T-2" },
            },
          ],
        },
      }),
    };
    const at = await page(() => (
      <HistoryDialog bridge={continuedBridge} project="p" member={worker} onClose={() => undefined} />
    ));
    const rendered = [...at.querySelectorAll(".history-item")].map((el) => el.textContent ?? "");
    expect(rendered).toHaveLength(4);
    expect(rendered[0]).toContain("w1 (T-1)");
    expect(rendered[1]).toContain("alpha-only-in-first-task");
    expect(rendered[2]).toContain("w1 (T-2)");
    expect(rendered[3]).toContain("beta-only-in-second-task");
    const fullText = at.querySelector(".history-stream")?.textContent ?? "";
    expect(fullText.split("alpha-only-in-first-task")).toHaveLength(2);
    expect(fullText.split("beta-only-in-second-task")).toHaveLength(2);
  });

  it("marks the heading of a conversation a fork keeps with the thread it was held in, and no other", async () => {
    const items: HistoryItemView[] = [
      { id: "h-e-1", kind: "notice", text: "── the Chief on claude ──", meta: { runsOn: "claude", originThread: "Billing" } },
      { id: "s-1", kind: "prompt", text: "Ship the invoices", meta: { from: "the person" } },
      { id: "h-e-2", kind: "notice", text: "── the Chief on claude ──", meta: { runsOn: "claude", originThread: "Pantry" } },
      { id: "h-e-3", kind: "notice", text: "── the Chief on claude ──", meta: { runsOn: "claude", originThread: "Removed since" } },
      { id: "h-now", kind: "notice", text: "── the Chief on claude, now ──", meta: { runsOn: "claude" } },
    ];
    const forked: Bridge = {
      onEvent: () => () => undefined,
      request: async (): Promise<HostResponse> => ({ kind: "board", reply: { reply: "history", text: "", page: 1, pages: 1, items } }),
    };
    const at = await page(() => <HistoryDialog bridge={forked} project="p" projects={THREADS} member={chief} onClose={() => undefined} />);
    const pills = (id: string) => [...at.querySelectorAll(`[data-id="${id}"] .history-notice-pill`)].map((one) => one.textContent);
    expect(pills("h-e-1")).toEqual(["claude", "before the fork, in Billing"]);
    expect(pills("h-e-2")).toEqual(["claude", "before the fork, in Main"]);
    expect(pills("h-e-3")).toEqual(["claude", "before the fork, in Removed since"]);
    expect(pills("h-now")).toEqual(["claude"]);
  });

  it("shows refusal alert when the board refuses", async () => {
    const refusing: Bridge = {
      onEvent: () => () => undefined,
      request: async () => ({ kind: "error", code: "refused", message: "no home folder is known to this host" }),
    };
    const at = await page(() => <HistoryDialog bridge={refusing} project="p" member={chief} onClose={() => undefined} />);
    expect(at.querySelector(".history-member-badge")?.textContent).toBe("@chief");
    expect(at.querySelector("[role=alert]")?.textContent).toBe("no home folder is known to this host");
  });

  it("labels a Consensus Coordinator as 'consensus coordinator' and a regular Counsel as 'counsel' in the header", async () => {
    const coordinator = member("coord", {
      role: "counsel",
      harness: "claude",
      model: "opus",
      isConsensusCoordinator: true,
    });
    const regularCounsel = member("c1", {
      role: "counsel",
      harness: "codex",
      model: "gpt-5",
      isConsensusCoordinator: false,
    });
    const { bridge } = host();

    const coordPage = await page(() => <HistoryDialog bridge={bridge} project="p" member={coordinator} onClose={() => undefined} />);
    expect(coordPage.querySelector(".history-member-badge")?.textContent).toBe("@coord");
    expect(coordPage.querySelector(".history-role-tag")?.textContent).toBe("consensus coordinator");

    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();

    const counselPage = await page(() => <HistoryDialog bridge={bridge} project="p" member={regularCounsel} onClose={() => undefined} />);
    expect(counselPage.querySelector(".history-member-badge")?.textContent).toBe("@c1");
    expect(counselPage.querySelector(".history-role-tag")?.textContent).toBe("counsel");
  });

  it("SafeMarkdown renders safe http/https links, strips javascript:/data: links, and emits zero <img> or raw HTML", () => {
    const html = renderToStaticMarkup(
      <SafeMarkdown
        text={[
          "# Heading",
          "",
          "Safe [link](https://example.com/a) and bad [xss](javascript:alert(1)) and [data](data:text/html,hi).",
          "",
          "Image ![diagram](https://evil.example/track.png) and raw <script>alert(1)</script><img src=x onerror=alert(1)>.",
          "",
          "```ts",
          "const x = 1;",
          "```",
        ].join("\n")}
      />,
    );
    const doc = new DOMParser().parseFromString(html, "text/html");
    expect(doc.querySelectorAll("img").length).toBe(0);
    expect(doc.querySelectorAll("script").length).toBe(0);
    const links = [...doc.querySelectorAll("a")];
    expect(links.length).toBe(1);
    expect(links[0]?.getAttribute("href")).toBe("https://example.com/a");
    expect(links[0]?.getAttribute("rel")).toBe("noopener noreferrer");
    expect(links[0]?.getAttribute("target")).toBe("_blank");
    expect(doc.body.textContent).toContain("[image: diagram]");
    expect(doc.body.textContent).toContain("<script>alert(1)</script>");
    expect(doc.querySelector("pre.md-code code")?.textContent).toBe("const x = 1;");
  });
});

describe("History Dialogue-only toggle and explicit Copy to Counsel (ITCS-03)", () => {
  const counsel1 = member("counsel1", { role: "counsel", harness: "claude", model: "opus", running: true, paneId: "pane-c1" });
  const counsel2 = member("counsel2", { role: "counsel", harness: "codex", model: "gpt-5", running: true, paneId: "pane-c2" });

  const MIXED_ITEMS: HistoryItemView[] = [
    { id: "notice:0", kind: "notice", text: "Session started", meta: { taskId: "T-1" } },
    { id: "said:1", kind: "prompt", text: "Compare the two caching options.", atMs: 1_700_000_000_000, meta: { from: "the person" } },
    { id: "said:2", kind: "thinking", text: "Weighing TTL vs invalidation.", atMs: 1_700_000_030_000 },
    { id: "said:3", kind: "tool", text: "Read src/cache.ts", atMs: 1_700_000_060_000, meta: { tool: "Read", detail: "src/cache.ts" } },
    { id: "said:4", kind: "compaction", text: "Earlier turns compacted.", atMs: 1_700_000_090_000 },
    { id: "said:5", kind: "text", text: "Option B avoids stale reads under concurrent writers.", atMs: 1_700_000_120_000 },
  ];

  function copyHost(options: { items?: HistoryItemView[]; onCopy?: (call: Extract<BoardCall, { call: "counselCopy" }>) => HostResponse } = {}) {
    const calls: BoardCall[] = [];
    let copySeq = 40;
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (request): Promise<HostResponse> => {
        if (request.op !== "board") return { kind: "ok" };
        calls.push(request.call);
        if (request.call.call === "history") {
          const all = options.items ?? MIXED_ITEMS;
          const { tools, dialogue, find } = request.call;
          let items = all;
          if (dialogue) {
            items = items.filter((item) => item.kind === "prompt" || item.kind === "text");
          } else if (!tools) {
            items = items.filter((item) => item.kind !== "tool");
          }
          if (find) {
            items = items.filter((item) => item.text.toLowerCase().includes(find.toLowerCase()));
          }
          return {
            kind: "board",
            reply: { reply: "history", text: "", page: 1, pages: 1, items },
          };
        }
        if (request.call.call === "counselCopy") {
          if (options.onCopy) return options.onCopy(request.call);
          const id = `m-${++copySeq}`;
          return {
            kind: "board",
            reply: {
              reply: "message",
              message: {
                id,
                from: "you",
                fromRole: null,
                to: request.call.to,
                taskId: null,
                kind: "note",
                body: request.call.body,
                replyTo: null,
                createdAtMs: 1_700_000_300_000,
              },
            },
          };
        }
        return { kind: "error", code: "refused", message: "unexpected" };
      },
    };
    return { bridge, calls };
  }

  function setInput(el: HTMLTextAreaElement | HTMLInputElement, value: string) {
    const proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    act(() => {
      Object.getOwnPropertyDescriptor(proto, "value")?.set?.call(el, value);
      el.dispatchEvent(new Event("input", { bubbles: true }));
    });
  }

  function setSelect(el: HTMLSelectElement, value: string) {
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")?.set?.call(el, value);
      el.dispatchEvent(new Event("change", { bubbles: true }));
    });
  }

  it("toggles Dialogue only mutually exclusively with Tool calls, sends dialogue: true, and shows explicit empty feedback", async () => {
    const { bridge, calls } = copyHost();
    const at = await page(() => <HistoryDialog bridge={bridge} project="p" member={chief} onClose={() => undefined} />);

    const dialogueBtn = button(at, "Dialogue only");
    const toolsBtn = button(at, "Tool calls");
    expect(dialogueBtn.getAttribute("aria-pressed")).toBe("false");
    expect(toolsBtn.getAttribute("aria-pressed")).toBe("false");

    // Turn on Dialogue only -> sends dialogue: true, tools: false
    await act(async () => dialogueBtn.click());
    expect(dialogueBtn.getAttribute("aria-pressed")).toBe("true");
    expect(toolsBtn.getAttribute("aria-pressed")).toBe("false");
    expect(histories(calls).at(-1)).toEqual({
      call: "history",
      of: "chief",
      page: null,
      find: null,
      tools: false,
      dialogue: true,
      limit: 120,
    });
    expect([...at.querySelectorAll(".history-item")].map((el) => el.getAttribute("data-id"))).toEqual(["said:1", "said:5"]);

    // Turn on Tool calls -> turns off Dialogue only automatically
    await act(async () => toolsBtn.click());
    expect(toolsBtn.getAttribute("aria-pressed")).toBe("true");
    expect(dialogueBtn.getAttribute("aria-pressed")).toBe("false");
    expect(histories(calls).at(-1)).toEqual({
      call: "history",
      of: "chief",
      page: null,
      find: null,
      tools: true,
      limit: 120,
    });

    // Turn Dialogue only back on -> turns off Tool calls automatically
    await act(async () => dialogueBtn.click());
    expect(dialogueBtn.getAttribute("aria-pressed")).toBe("true");
    expect(toolsBtn.getAttribute("aria-pressed")).toBe("false");
    expect(histories(calls).at(-1)).toEqual({
      call: "history",
      of: "chief",
      page: null,
      find: null,
      tools: false,
      dialogue: true,
      limit: 120,
    });

    // Empty dialogue search shows explicit empty-result wording
    const search = at.querySelector<HTMLInputElement>("[aria-label=\"Search chief's history\"]")!;
    setInput(search, "nonexistent");
    await act(async () => at.querySelector<HTMLFormElement>("form.history-search")?.requestSubmit());
    expect(at.querySelector(".history-empty")?.textContent).toBe('No dialogue entries matched "nonexistent".');
  });

  it("supports single-item Copy to Counsel with live preview, isolation notice, refusal display, and delivery", async () => {
    let failNext = true;
    const { bridge, calls } = copyHost({
      onCopy: (call) => {
        if (failNext) {
          failNext = false;
          return { kind: "error", code: "refused", message: "counsel copy refused by host" };
        }
        return {
          kind: "board",
          reply: {
            reply: "message",
            message: {
              id: "m-42",
              from: "you",
              fromRole: null,
              to: call.to,
              taskId: null,
              kind: "note",
              body: `[Copy shared by the user — ${call.source}]\n\n${call.body}`,
              replyTo: null,
              createdAtMs: 1_700_000_300_000,
            },
          },
        };
      },
    });
    const at = await page(() => (
      <HistoryDialog bridge={bridge} project="p" member={chief} counsels={[counsel1, counsel2]} onClose={() => undefined} />
    ));

    // Only prompt and text blocks offer Copy to Counsel (not thinking/compaction/notice).
    expect(at.querySelector("[data-id='said:2'] .history-copy-btn")).toBeNull();
    expect(at.querySelector("[data-id='said:4'] .history-copy-btn")).toBeNull();
    expect(at.querySelector("[data-id='notice:0'] .history-copy-btn")).toBeNull();
    const copyBtn = at.querySelector<HTMLButtonElement>("[data-id='said:5'] .history-copy-btn")!;
    expect(copyBtn.textContent).toBe("Copy to Counsel");

    act(() => copyBtn.click());

    const copyDialog = at.querySelector(".counsel-copy-form")!;
    expect(copyDialog).not.toBeNull();
    const targetSelect = copyDialog.querySelector<HTMLSelectElement>("select[aria-label='Target Counsel']")!;
    expect([...targetSelect.options].map((o) => o.value)).toEqual(["counsel1", "counsel2"]);
    const snippetBox = copyDialog.querySelector<HTMLTextAreaElement>("textarea[aria-label='Snippet to copy']")!;
    expect(snippetBox.value).toBe("Option B avoids stale reads under concurrent writers.");

    // Preview shows exact attributed copy and updates live when edited
    expect(copyDialog.querySelector(".counsel-copy-preview")?.textContent).toBe(
      "[Copy shared by the user — from @chief history]\n\nOption B avoids stale reads under concurrent writers.",
    );
    setSelect(targetSelect, "counsel2");
    expect(copyDialog.querySelector(".counsel-copy-isolation")?.textContent).toBe(
      "Sends only this copy from you to @counsel2. Does not grant access to other Counsel histories or drafts.",
    );

    // Trimming to blank disables Send copy
    setInput(snippetBox, "   ");
    expect(button(copyDialog, "Send copy").disabled).toBe(true);

    setInput(snippetBox, "  Option B avoids stale reads.  ");
    expect(button(copyDialog, "Send copy").disabled).toBe(false);
    expect(copyDialog.querySelector(".counsel-copy-preview")?.textContent).toBe(
      "[Copy shared by the user — from @chief history]\n\nOption B avoids stale reads.",
    );

    // Refusal keeps dialog open and displays alert
    await act(async () => button(copyDialog, "Send copy").click());
    expect(copyDialog.querySelector("[role='alert']")?.textContent).toBe("counsel copy refused by host");
    expect(at.querySelector(".counsel-copy-form")).not.toBeNull();

    // Retry succeeds -> sends counselCopy, closes preview dialog, and shows confirmation banner
    await act(async () => button(copyDialog, "Send copy").click());
    expect(calls.filter((c) => c.call === "counselCopy").at(-1)).toEqual({
      call: "counselCopy",
      to: "counsel2",
      body: "Option B avoids stale reads.",
      source: "from @chief history",
    });
    expect(at.querySelector(".counsel-copy-form")).toBeNull();
    expect(at.querySelector(".counsel-copy-banner")?.textContent).toContain("Sent copy m-42 to @counsel2.");
  });

  it("supports multi-item selection -> preview -> send to sibling Counsel and excludes self-Counsel", async () => {
    const { bridge, calls } = copyHost();
    const at = await page(() => (
      <HistoryDialog bridge={bridge} project="p" member={counsel1} counsels={[counsel1, counsel2]} onClose={() => undefined} />
    ));

    act(() => button(at, "Select to copy").click());
    expect(at.querySelector(".history-select-count")?.textContent).toBe("0 selected");
    expect(button(at, "Preview & copy to Counsel…").disabled).toBe(true);

    const check1 = at.querySelector<HTMLInputElement>("[data-id='said:1'] input[type='checkbox']")!;
    const check5 = at.querySelector<HTMLInputElement>("[data-id='said:5'] input[type='checkbox']")!;
    act(() => {
      check1.click();
      check5.click();
    });
    expect(at.querySelector(".history-select-count")?.textContent).toBe("2 selected");
    expect(button(at, "Preview & copy to Counsel…").disabled).toBe(false);

    act(() => button(at, "Preview & copy to Counsel…").click());
    const copyDialog = at.querySelector(".counsel-copy-form")!;
    // Self-Counsel (counsel1) is excluded, leaving only @counsel2 as a read-only target badge
    expect(copyDialog.querySelector("select[aria-label='Target Counsel']")).toBeNull();
    expect(copyDialog.querySelector(".counsel-copy-target-badge")?.textContent).toBe("@counsel2");
    const expectedExcerpt = "the person:\nCompare the two caching options.\n\n@counsel1:\nOption B avoids stale reads under concurrent writers.";
    expect(copyDialog.querySelector<HTMLTextAreaElement>("textarea[aria-label='Snippet to copy']")?.value).toBe(expectedExcerpt);
    expect(copyDialog.querySelector(".counsel-copy-preview")?.textContent).toBe(
      `[Copy shared by the user — from @counsel1 history]\n\n${expectedExcerpt}`,
    );

    await act(async () => button(copyDialog, "Send copy").click());
    expect(calls.filter((c) => c.call === "counselCopy")).toEqual([
      {
        call: "counselCopy",
        to: "counsel2",
        body: expectedExcerpt,
        source: "from @counsel1 history",
      },
    ]);
    expect(at.querySelector(".counsel-copy-form")).toBeNull();
    expect(at.querySelector(".history-select-bar")).toBeNull();
    expect(at.querySelector(".counsel-copy-banner")?.textContent).toContain("Sent copy m-41 to @counsel2.");
  });

  it("hides all copy controls when viewing the sole Counsel seat (self-Counsel excluded)", async () => {
    const { bridge } = copyHost();
    const at = await page(() => (
      <HistoryDialog bridge={bridge} project="p" member={counsel1} counsels={[counsel1]} onClose={() => undefined} />
    ));

    expect(at.querySelector(".history-copy-btn")).toBeNull();
    expect([...at.querySelectorAll("button")].some((b) => b.textContent === "Select to copy")).toBe(false);
  });

  it("keeps picked target pinned on roster rerender, blocks silent fallback, and requires explicit reselection", async () => {
    const counsel = member("counsel", { role: "counsel", harness: "claude", model: "opus", running: true, paneId: "pane-c" });
    const { bridge, calls } = copyHost();
    const at = await page(() => (
      <HistoryDialog bridge={bridge} project="p" member={chief} counsels={[counsel, counsel2]} onClose={() => undefined} />
    ));

    act(() => at.querySelector<HTMLButtonElement>("[data-id='said:5'] .history-copy-btn")!.click());
    const copyDialog = at.querySelector<HTMLFormElement>(".counsel-copy-form")!;
    const initialSelect = copyDialog.querySelector<HTMLSelectElement>("select[aria-label='Target Counsel']")!;
    setSelect(initialSelect, "counsel2");
    expect(copyDialog.querySelector(".counsel-copy-preview-group .counsel-copy-field-label")?.textContent).toBe(
      "Exact message @counsel2 will receive",
    );

    // Live roster refresh removes @counsel2, leaving only @counsel.
    await act(async () =>
      root?.render(
        <HistoryDialog bridge={bridge} project="p" member={chief} counsels={[counsel]} onClose={() => undefined} />,
      ),
    );

    expect(button(copyDialog, "Send copy").disabled).toBe(true);
    const alert = copyDialog.querySelector("[role='alert']");
    expect(alert?.textContent).toContain("@counsel2");
    expect(alert?.textContent).toContain("no longer available");
    expect(copyDialog.querySelector(".counsel-copy-preview-group .counsel-copy-field-label")?.textContent).toBe(
      "Exact message the selected Counsel will receive",
    );
    expect(copyDialog.querySelector(".counsel-copy-isolation")?.textContent).not.toContain("@counsel");

    // Even with only one remaining Counsel, <select> shows an unselected disabled placeholder and requires explicit selection.
    const reselect = copyDialog.querySelector<HTMLSelectElement>("select[aria-label='Target Counsel']")!;
    expect(reselect).not.toBeNull();
    expect(reselect.value).toBe("");
    expect(reselect.getAttribute("aria-invalid")).toBe("true");
    expect([...reselect.options].map((o) => ({ value: o.value, disabled: o.disabled, text: o.textContent }))).toEqual([
      { value: "", disabled: true, text: "Select a Counsel…" },
      { value: "counsel", disabled: false, text: "@counsel · Claude Code · opus" },
    ]);

    // Submitting directly before explicit reselection must not silently send to @counsel.
    await act(async () => copyDialog.requestSubmit());
    expect(calls.filter((c) => c.call === "counselCopy")).toEqual([]);

    // Explicitly choosing @counsel clears the warning, updates preview/isolation, re-enables Send copy, and delivers to @counsel.
    setSelect(reselect, "counsel");
    expect(copyDialog.querySelector("[role='alert']")).toBeNull();
    expect(reselect.value).toBe("counsel");
    expect(reselect.getAttribute("aria-invalid")).toBeNull();
    expect(copyDialog.querySelector(".counsel-copy-preview-group .counsel-copy-field-label")?.textContent).toBe(
      "Exact message @counsel will receive",
    );
    expect(copyDialog.querySelector(".counsel-copy-isolation")?.textContent).toContain("to @counsel.");
    expect(button(copyDialog, "Send copy").disabled).toBe(false);

    await act(async () => button(copyDialog, "Send copy").click());
    expect(calls.filter((c) => c.call === "counselCopy")).toEqual([
      {
        call: "counselCopy",
        to: "counsel",
        body: "Option B avoids stale reads under concurrent writers.",
        source: "from @chief history",
      },
    ]);
    expect(at.querySelector(".counsel-copy-form")).toBeNull();
    expect(at.querySelector(".counsel-copy-banner")?.textContent).toContain("Sent copy m-41 to @counsel.");
  });

  it("disables Send copy and shows an empty-targets warning when a roster rerender removes all Counsel seats", async () => {
    const counsel = member("counsel", { role: "counsel", harness: "claude", model: "opus", running: true, paneId: "pane-c" });
    const { bridge, calls } = copyHost();
    const at = await page(() => (
      <HistoryDialog bridge={bridge} project="p" member={chief} counsels={[counsel, counsel2]} onClose={() => undefined} />
    ));

    act(() => at.querySelector<HTMLButtonElement>("[data-id='said:5'] .history-copy-btn")!.click());
    const copyDialog = at.querySelector<HTMLFormElement>(".counsel-copy-form")!;
    setSelect(copyDialog.querySelector<HTMLSelectElement>("select[aria-label='Target Counsel']")!, "counsel2");

    // Live roster refresh removes ALL Counsel targets.
    await act(async () =>
      root?.render(<HistoryDialog bridge={bridge} project="p" member={chief} counsels={[]} onClose={() => undefined} />),
    );

    expect(at.querySelector(".counsel-copy-form")).not.toBeNull();
    expect(button(copyDialog, "Send copy").disabled).toBe(true);
    expect(copyDialog.querySelector("select[aria-label='Target Counsel']")).toBeNull();
    expect(copyDialog.querySelector(".counsel-copy-target-badge")).toBeNull();
    const alert = copyDialog.querySelector("[role='alert']");
    expect(alert?.textContent).toContain("@counsel2");
    expect(alert?.textContent).toContain("No eligible Counsel seats remain.");

    await act(async () => copyDialog.requestSubmit());
    expect(calls.filter((c) => c.call === "counselCopy")).toEqual([]);

    act(() => button(copyDialog, "Cancel").click());
    expect(at.querySelector(".counsel-copy-form")).toBeNull();
  });

  it("switches a single-target dialog to an explicit picker when its sole target is replaced on rerender", async () => {
    const counsel = member("counsel", { role: "counsel", harness: "claude", model: "opus", running: true, paneId: "pane-c" });
    const { bridge, calls } = copyHost();
    const at = await page(() => (
      <HistoryDialog bridge={bridge} project="p" member={chief} counsels={[counsel2]} onClose={() => undefined} />
    ));

    act(() => at.querySelector<HTMLButtonElement>("[data-id='said:5'] .history-copy-btn")!.click());
    const copyDialog = at.querySelector<HTMLFormElement>(".counsel-copy-form")!;
    expect(copyDialog.querySelector("select[aria-label='Target Counsel']")).toBeNull();
    expect(copyDialog.querySelector(".counsel-copy-target-badge")?.textContent).toBe("@counsel2");

    // Live roster refresh replaces @counsel2 with @counsel.
    await act(async () =>
      root?.render(
        <HistoryDialog bridge={bridge} project="p" member={chief} counsels={[counsel]} onClose={() => undefined} />,
      ),
    );

    expect(button(copyDialog, "Send copy").disabled).toBe(true);
    expect(copyDialog.querySelector("[role='alert']")?.textContent).toContain("@counsel2");
    expect(copyDialog.querySelector(".counsel-copy-target-badge")).toBeNull();
    expect(copyDialog.querySelector(".counsel-copy-preview-group .counsel-copy-field-label")?.textContent).toBe(
      "Exact message the selected Counsel will receive",
    );
    const reselect = copyDialog.querySelector<HTMLSelectElement>("select[aria-label='Target Counsel']")!;
    expect(reselect).not.toBeNull();
    expect(reselect.value).toBe("");

    setSelect(reselect, "counsel");
    expect(copyDialog.querySelector("[role='alert']")).toBeNull();
    expect(button(copyDialog, "Send copy").disabled).toBe(false);
    await act(async () => button(copyDialog, "Send copy").click());
    expect(calls.filter((c) => c.call === "counselCopy")).toEqual([
      {
        call: "counselCopy",
        to: "counsel",
        body: "Option B avoids stale reads under concurrent writers.",
        source: "from @chief history",
      },
    ]);
  });
});
