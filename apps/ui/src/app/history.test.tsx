// @vitest-environment jsdom
// CF3-style single-stream History viewer for Chief, Leads, and Workers (`A2-17`).

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { HistoryItemView } from "../bindings/HistoryItemView";
import type { HostResponse } from "../bindings/HostResponse";
import type { MemberView } from "../bindings/MemberView";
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
  switchingTo: null,
  note: null,
  ownHands: false,
  backupOf: null,
  tier: over.role === "chief" || over.role === "lead" ? null : "standard",
  terminals: [],
  ...over,
});
const chief = member("chief", { role: "chief", running: true, paneId: "pane-chief" });
const lead = member("lead1", { role: "lead", running: true, paneId: "pane-lead1" });
const worker = member("w1");
const board = (members: MemberView[]): BoardView => ({
  project: { slug: "p", name: "p", dir: "/p", description: null, paused: false },
  members,
  tasks: [],
  unreadForYou: 0,
  change: 1,
});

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
  it("shows a History button on Counsel, Chief, Lead, AND Worker cards", () => {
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
            board={board([chief, counsel, lead, worker])}
            leads={[lead]}
            shown={["lead1", "w1"]}
            workers={[worker]}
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
    expect([has("counsel"), has("chief"), has("lead1"), has("w1")]).toEqual([true, true, true, true]);
  });

  it("renders a single continuous stream, prepends earlier cursor pages without duplicates, and searches", async () => {
    const { bridge, calls } = host();
    const at = await page(() => <HistoryDialog bridge={bridge} project="p" member={lead} onClose={() => undefined} />);
    expect(at.querySelector("dialog.history-viewer")).not.toBeNull();
    expect(at.querySelector("#history-title")?.textContent).toBe("History");
    expect(at.querySelector(".history-member-badge")?.textContent).toBe("@lead1");
    expect(histories(calls)).toEqual([
      { call: "history", of: "lead1", page: null, find: null, tools: false, limit: 120 },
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
      of: "lead1",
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
    const input = at.querySelector<HTMLInputElement>("[aria-label=\"Search lead1's history\"]");
    if (!input) throw new Error("no search input");
    expect(input.maxLength).toBe(1000);
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(input, "quill");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => at.querySelector<HTMLFormElement>("form.history-search")?.requestSubmit());
    expect(histories(calls).at(-1)).toEqual({
      call: "history",
      of: "lead1",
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

  it("shows refusal alert when the board refuses", async () => {
    const refusing: Bridge = {
      onEvent: () => () => undefined,
      request: async () => ({ kind: "error", code: "refused", message: "no home folder is known to this host" }),
    };
    const at = await page(() => <HistoryDialog bridge={refusing} project="p" member={chief} onClose={() => undefined} />);
    expect(at.querySelector(".history-member-badge")?.textContent).toBe("@chief");
    expect(at.querySelector("[role=alert]")?.textContent).toBe("no home folder is known to this host");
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
