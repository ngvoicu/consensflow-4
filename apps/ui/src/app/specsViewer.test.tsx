// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { HostResponse } from "../bindings/HostResponse";
import type { MemberView } from "../bindings/MemberView";
import type { Bridge } from "../host/bridge";
import { ProjectSettingsDialog } from "./dialogs/ProjectSettingsDialog";
import { SpecsDialog } from "./dialogs/SpecsDialog";
import { looksModelDerivedName, suggestedModelName } from "./projectForms";
import {
  MAX_SPEC_DIAGRAMS,
  quietCss,
  quietDiagramCode,
  sanitizeMermaidSvg,
  setMermaidLoaderForTests,
} from "./specDiagrams";
import { arrange, frontmatter, linkTarget, readRegistry } from "./specsFolder";

beforeAll(() => {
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
});

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
  setMermaidLoaderForTests(null);
});

async function flush(turns = 4): Promise<void> {
  for (let i = 0; i < turns; i += 1) {
    await act(async () => {
      await Promise.resolve();
    });
  }
}

async function mount(element: React.ReactElement): Promise<HTMLElement> {
  const page = document.createElement("div");
  document.body.append(page);
  root = createRoot(page);
  await act(async () => {
    root?.render(element);
  });
  await flush();
  return page;
}

function makeSpecsBridge(): { bridge: Bridge; calls: BoardCall[] } {
  const calls: BoardCall[] = [];
  const registryText = [
    "# Spec Registry",
    "",
    "| ID | Title | Status | Priority | Progress | Updated |",
    "| --- | --- | --- | --- | --- | --- |",
    "| [auth-flow](./auth-flow/SPEC.md) | Authentication Flow | active | P0 | 3/5 | 2026-12-06 |",
    "| billing | Billing Engine | completed | P1 | 4/4 | 2026-12-01 |",
  ].join("\n");
  const authSpec = [
    "---",
    "id: auth-flow",
    "status: active",
    "owner: chief",
    "---",
    "",
    "# Authentication Flow",
    "",
    "| Phase | Goal |",
    "| --- | --- |",
    "| 1 | Token validation |",
    "",
    "- [x] Add login route",
    "- [ ] Add refresh token rotation",
    "",
    "See [research notes](./research-01.md) for benchmarks.",
  ].join("\n");
  const research = "# Research 01\n\nBenchmarks look solid.";

  const bridge: Bridge = {
    onEvent: () => () => undefined,
    request: async (req): Promise<HostResponse> => {
      if (req.op !== "board") return { kind: "ok" };
      calls.push(req.call);
      if (req.call.call === "specsTree") {
        return {
          kind: "board",
          reply: {
            reply: "specsTree",
            tree: {
              folder: ".specs",
              effective: { on: true, folder: ".specs", variant: "core" },
              exists: true,
              truncated: false,
              entries: [
                { name: "assets", path: "assets", kind: "dir", size: null, entries: [{ name: "spec.css", path: "assets/spec.css", kind: "file", size: 120, entries: [] }] },
                { name: "billing", path: "billing", kind: "dir", size: null, entries: [{ name: "SPEC.md", path: "billing/SPEC.md", kind: "file", size: 42, entries: [] }] },
                {
                  name: "auth-flow",
                  path: "auth-flow",
                  kind: "dir",
                  size: null,
                  entries: [
                    { name: "research-01.md", path: "auth-flow/research-01.md", kind: "file", size: research.length, entries: [] },
                    { name: "SPEC.md", path: "auth-flow/SPEC.md", kind: "file", size: authSpec.length, entries: [] },
                    { name: "diagram.png", path: "auth-flow/diagram.png", kind: "file", size: 8, entries: [] },
                  ],
                },
                { name: "registry.md", path: "registry.md", kind: "file", size: registryText.length, entries: [] },
              ],
            },
          },
        };
      }
      if (req.call.call === "specsFile") {
        const p = req.call.path;
        if (p === "registry.md") {
          return { kind: "board", reply: { reply: "specsFile", file: { folder: ".specs", path: p, content: registryText, isHtml: false, size: registryText.length, truncated: false } } };
        }
        if (p === "auth-flow/SPEC.md") {
          return { kind: "board", reply: { reply: "specsFile", file: { folder: ".specs", path: p, content: authSpec, isHtml: false, size: authSpec.length, truncated: false } } };
        }
        if (p === "auth-flow/research-01.md") {
          return { kind: "board", reply: { reply: "specsFile", file: { folder: ".specs", path: p, content: research, isHtml: false, size: research.length, truncated: false } } };
        }
        if (p === "auth-flow/diagram.png") {
          return {
            kind: "board",
            reply: {
              reply: "specsFile",
              file: { folder: ".specs", path: p, content: "", isHtml: false, imageBase64: "iVBORw0KGgo=", imageMime: "image/png", size: 8, truncated: false },
            },
          };
        }
      }
      return { kind: "ok" };
    },
  };
  return { bridge, calls };
}

describe("CF3-style Specs viewer & helpers", () => {
  it("parses registry rows, arranges folders by registry title, extracts frontmatter, and resolves safe relative links", () => {
    const reg = readRegistry("| Title | ID | Progress | Priority | Status | Updated |\n| - | - | - | - | - | - |\n| One | [s1](./s1/SPEC.md) | 2/4 | P0 | active | 2026-12-06 |");
    expect(reg?.rows[0]).toMatchObject({ id: "s1", title: "One", done: 2, total: 4, status: "active", href: "./s1/SPEC.md" });

    const tree = arrange(
      [
        { name: "assets", path: "assets", kind: "dir", size: null, entries: [] },
        { name: "s1", path: "s1", kind: "dir", size: null, entries: [{ name: "research-2.md", path: "s1/research-2.md", kind: "file", size: 1, entries: [] }, { name: "SPEC.md", path: "s1/SPEC.md", kind: "file", size: 1, entries: [] }] },
        { name: "registry.md", path: "registry.md", kind: "file", size: 1, entries: [] },
      ],
      reg?.rows ?? [],
    );
    expect(tree.map((e) => e.label)).toEqual(["registry.md", "One", "assets"]);
    expect(tree[1]?.kind === "dir" && tree[1].entries.map((e) => e.name)).toEqual(["SPEC.md", "research-2.md"]);
    expect(tree[2]?.kind === "dir" && tree[2].open).toBe(false);

    const fm = frontmatter("---\nid: s1\nstatus: active\n---\n# Hi");
    expect(fm).toEqual({ fields: [["id", "s1"], ["status", "active"]], body: "# Hi" });

    const files = new Set(["registry.md", "s1/SPEC.md", "s1/research-2.md"]);
    expect(linkTarget("s1/SPEC.md", "./research-2.md", ".specs", files)).toBe("s1/research-2.md");
    expect(linkTarget("s1/SPEC.md", "../../etc/passwd", ".specs", files)).toBeNull();
    expect(linkTarget("s1/SPEC.md", "https://example.com", ".specs", files)).toBeNull();
  });

  it("renders registry progress rows, navigates into frontmatter + GFM table + checkboxes + relative links + inline images", async () => {
    const { bridge } = makeSpecsBridge();
    const page = await mount(
      <SpecsDialog
        bridge={bridge}
        projectSlug="iym"
        projectName="IYM"
        onClose={() => undefined}
      />,
    );

    const authRow = page.querySelector<HTMLButtonElement>('button.registry-row[data-spec="auth-flow"]');
    expect(authRow).not.toBeNull();
    const actions = [...page.querySelectorAll<HTMLButtonElement>(".specs-viewer-actions button")].map((b) => b.textContent);
    expect(actions).toEqual(["Refresh", "Close"]);
    expect(page.querySelector(".specs-status-badge")?.textContent).toBe("Read-only");
    expect(page.querySelector("h2")?.textContent).toBe("Project specs of IYM");
    // The retired call to action of that name (with its ellipsis) stays gone: only the title says it.
    expect(page.textContent).not.toContain("Project specs…");
    expect(page.textContent).not.toContain("Specs settings");
    expect(page.textContent).not.toContain("App defaults");
    expect(page.textContent).toContain("3/5");
    expect(page.querySelector('[role="progressbar"]')).not.toBeNull();
    const summaries = [...page.querySelectorAll(".tree-folder > summary")].map((el) => el.textContent);
    expect(summaries).toEqual(["Authentication Flow", "Billing Engine", "assets"]);

    await act(async () => {
      authRow?.click();
    });
    await flush();
    expect(page.textContent).toContain("Token validation");
    expect(page.querySelector(".spec-fields")?.textContent).toContain("owner");
    expect(page.querySelectorAll('input[type="checkbox"]').length).toBe(2);

    const researchLink = [...page.querySelectorAll<HTMLButtonElement>("button.md-link")].find((b) => b.textContent === "research notes");
    expect(researchLink).toBeDefined();
    await act(async () => {
      researchLink?.click();
    });
    await flush();
    expect(page.textContent).toContain("Benchmarks look solid.");

    const imgBtn = page.querySelector<HTMLButtonElement>('button.tree-file[data-path="auth-flow/diagram.png"]');
    await act(async () => {
      imgBtn?.click();
    });
    await flush();
    const img = page.querySelector<HTMLImageElement>("img.specs-image");
    expect(img?.src).toBe("data:image/png;base64,iVBORw0KGgo=");
  });
});

describe("Model-derived member auto-rename", () => {
  it("detects model-derived handles without touching short custom handles", () => {
    expect(looksModelDerivedName("gpt-6-1-terra-max", "codex", "gpt-6-1-terra", "max")).toBe(true);
    expect(looksModelDerivedName("codex-gpt-6-2-astra-xhigh", "claude", "claude-fable-5-2", "high")).toBe(true);
    expect(looksModelDerivedName("w1", "codex", "gpt-6-1-terra", "max")).toBe(false);
    expect(looksModelDerivedName("alice", "claude", "claude-opus-5-5", "high")).toBe(false);

    expect(suggestedModelName("claude", "claude-opus-5-5", "high", [])).toBe("claude-opus-5-5-high");
    expect(suggestedModelName("claude", "claude-opus-5-5", "high", ["claude-opus-5-5-high"])).toBe("claude-opus-5-5-high-2");
    expect(suggestedModelName("agy", "gemini-4-neon-xhigh", "xhigh", [])).toBe("gemini-4-neon-xhigh");
    expect(suggestedModelName("codex", "", "", [], { backup: true })).toBe("codex-default-backup");
  });

  it("auto-updates a model-derived worker name when changing harness/model in ProjectSettingsDialog", async () => {
    const calls: BoardCall[] = [];
    const onRenamed = vi.fn();
    const worker: MemberView = {
      name: "gpt-6-1-terra-max",
      role: "worker",
      tier: "standard",
      backupOf: null,
      harness: "codex",
      model: "gpt-6-1-terra",
      modelName: "gpt-6-1-terra",
      effort: "max",
      args: [],
      running: false,
      stopped: false,
      status: null,
      paneId: null,
      startedOn: null,
      restartsAtRest: false,
      switchingTo: null,
      atRest: false,
      unread: 0,
      held: null,
      note: null,
      terminals: [],
    };
    const chief: MemberView = {
      ...worker,
      name: "chief",
      role: "chief",
      tier: null,
      harness: "agy",
      model: "gemini-4-neon-xhigh",
      modelName: "gemini-4-neon-xhigh",
      effort: null,
      running: true,
    };
    const board: BoardView = {
      project: { slug: "iym", name: "IYM", dir: "/work/iym", description: null, paused: false },
      members: [chief, worker],
      tasks: [],
      unreadForYou: 0,
      change: 1,
    };
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req): Promise<HostResponse> => {
        if (req.op !== "board") return { kind: "ok" };
        calls.push(req.call);
        if (req.call.call === "harnesses") {
          return {
            kind: "board",
            reply: {
              reply: "harnesses",
              harnesses: [
                { id: "codex", displayName: "Codex", installed: true, canGenerateImages: true, supportsMcp: true, version: "1.0" },
                { id: "claude", displayName: "Claude Code", installed: true, canGenerateImages: false, supportsMcp: true, version: "2.1" },
              ],
            },
          };
        }
        if (req.call.call === "models") {
          const isClaude = req.call.harness === "claude";
          return {
            kind: "board",
            reply: {
              reply: "models",
              harness: req.call.harness,
              read: isClaude ? "tok-claude" : "tok-codex",
              listing: {
                models: isClaude
                  ? [{ id: "claude-opus-5-5", label: "Claude Opus 5.5", efforts: ["high"], defaultEffort: "high", markedDefault: true }]
                  : [{ id: "gpt-6-1-terra", label: "GPT 6.1 Terra", efforts: ["max"], defaultEffort: "max", markedDefault: true }],
                readAt: 1,
                freshness: { state: "fresh" },
                how: "mock",
              },
            },
          };
        }
        if (req.call.call === "memberChange") {
          return {
            kind: "board",
            reply: {
              reply: "memberChanged",
              member: {
                ...worker,
                name: req.call.new_name ?? req.call.name,
                harness: req.call.harness,
                model: req.call.model,
                modelName: req.call.model,
                effort: req.call.effort ?? null,
              },
            },
          };
        }
        return { kind: "ok" };
      },
    };

    const page = await mount(
      <ProjectSettingsDialog bridge={bridge} board={board} onChanged={() => undefined} onRenamed={onRenamed} onClose={() => undefined} />,
    );
    const editBtn = page.querySelector<HTMLButtonElement>('button[aria-label="Edit gpt-6-1-terra-max"]');
    await act(async () => {
      editBtn?.click();
    });
    await flush();

    const harnessSelect = page.querySelector<HTMLSelectElement>('select[aria-label="Harness for gpt-6-1-terra-max"]');
    expect(harnessSelect).not.toBeNull();
    const setSelect = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")?.set;
    await act(async () => {
      setSelect?.call(harnessSelect, "claude");
      harnessSelect?.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await flush(6);

    const nameInput = page.querySelector<HTMLInputElement>('input[aria-label="Name for gpt-6-1-terra-max"]');
    expect(nameInput?.value).toBe("claude-opus-5-5-high");

    const form = page.querySelector<HTMLFormElement>("form.staff-add");
    await act(async () => {
      form?.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    });
    await flush();
    expect(calls.find((c) => c.call === "memberChange")).toMatchObject({
      call: "memberChange",
      name: "gpt-6-1-terra-max",
      new_name: "claude-opus-5-5-high",
      harness: "claude",
      model: "claude-opus-5-5",
      effort: "high",
    });
    expect(onRenamed).toHaveBeenCalledWith("gpt-6-1-terra-max", "claude-opus-5-5-high");
    expect(calls.some((c) => c.call === "specsGet")).toBe(false);
  });
});

async function flushMacrotasks(count = 4): Promise<void> {
  for (let i = 0; i < count; i += 1) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
  }
}

describe("Offline Mermaid rendering & SVG sanitization", () => {
  it("strips dangerous CSS directives, hex-escaped urls, node images, scripts, handlers, links, and external refs", () => {
    expect(quietCss("@import url('https://evil.test/a.css'); .x { fill: url(#grad); bg: u\\72l(https://evil.test/b.png); }"))
      .not.toMatch(/evil\.test|@import/i);
    expect(quietCss(".x { fill: url(#grad); }")).toContain("url(#grad)");
    expect(quietCss("@font-face { font-family: X; src: url(https://evil.test/f.woff2); } .ok { color: red; }"))
      .toContain(".ok { color: red; }");
    expect(quietCss(".x { background: -webkit-image-set(url(https://evil.test/x.png) 1x); }")).toContain("none");

    expect(quietDiagramCode('A@{ img: "https://evil.test/p.png", label: "Node" }')).toBe('A@{ img: "", label: "Node" }');
    expect(quietDiagramCode("B@{ 'img': 'https://evil.test/q.png' }")).toBe('B@{ \'img\': "" }');

    const dirty = [
      '<svg xmlns="http://www.w3.org/2000/svg" onload="alert(1)">',
      '<style>@import "https://evil.test/x.css"; .a { fill: url(#ok); background: u\\72l(https://evil.test/y); }</style>',
      "<script>alert(2)</script>",
      '<foreignObject><iframe src="https://evil.test"></iframe><img src="https://evil.test/pixel.png" /></foreignObject>',
      '<image href="https://evil.test/pic.png" />',
      '<animate attributeName="x" from="0" to="10" />',
      '<a href="javascript:alert(3)"><text onclick="alert(4)">Safe label</text></a>',
      '<use href="#local-def" />',
      '<use xlink:href="https://evil.test/ext.svg#id" style="background: url(https://evil.test/s)" />',
      "</svg>",
    ].join("");

    const clean = sanitizeMermaidSvg(dirty);
    expect(clean.getAttribute("onload")).toBeNull();
    expect(clean.querySelector("script, iframe, img, image, animate, a")).toBeNull();
    const text = clean.querySelector("text");
    expect(text?.textContent).toBe("Safe label");
    expect(text?.getAttribute("onclick")).toBeNull();
    const styleText = clean.querySelector("style")?.textContent ?? "";
    expect(styleText).toContain("url(#ok)");
    expect(styleText).not.toContain("evil.test");
    expect(styleText).not.toContain("@import");
    const uses = [...clean.querySelectorAll("use")];
    expect(uses[0]?.getAttribute("href")).toBe("#local-def");
    expect(uses[1]?.getAttribute("xlink:href")).toBeNull();
    expect(uses[1]?.getAttribute("style")).not.toContain("evil.test");

    expect(() => sanitizeMermaidSvg("<div>no svg here</div>")).toThrow("Mermaid drew nothing.");
  });

  it("draws ```mermaid fences with strict config, reports errors cleanly, and enforces the 50-diagram cap", async () => {
    const initialized: unknown[] = [];
    const renderedInputs: string[] = [];
    setMermaidLoaderForTests(async () => ({
      initialize(cfg) {
        initialized.push(cfg);
      },
      async render(id, text) {
        renderedInputs.push(text);
        if (text.includes("BROKEN")) {
          const orphan = document.createElement("div");
          orphan.id = `d${id}`;
          document.body.append(orphan);
          throw new Error("Syntax error in diagram");
        }
        return {
          svg: '<svg xmlns="http://www.w3.org/2000/svg"><script>evil()</script><g onclick="x()"><text>Flow OK</text></g></svg>',
        };
      },
    }));

    const mdDoc = [
      "# Architecture",
      "",
      "```mermaid",
      'flowchart LR\n  A@{ img: "https://evil.test/a.png" } --> B',
      "```",
      "",
      "```mermaid",
      "BROKEN",
      "```",
      "",
      ...Array.from({ length: MAX_SPEC_DIAGRAMS - 1 }, (_, i) => `\`\`\`mermaid\ngraph TD\n  N${i} --> M${i}\n\`\`\``),
    ].join("\n");

    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req): Promise<HostResponse> => {
        if (req.op !== "board") return { kind: "ok" };
        if (req.call.call === "specsTree") {
          return {
            kind: "board",
            reply: {
              reply: "specsTree",
              tree: {
                folder: ".specs",
                effective: { on: true, folder: ".specs", variant: "core" },
                exists: true,
                truncated: false,
                entries: [{ name: "arch.md", path: "arch.md", kind: "file", size: mdDoc.length, entries: [] }],
              },
            },
          };
        }
        if (req.call.call === "specsFile") {
          return {
            kind: "board",
            reply: {
              reply: "specsFile",
              file: { folder: ".specs", path: "arch.md", content: mdDoc, isHtml: false, size: mdDoc.length, truncated: false },
            },
          };
        }
        return { kind: "ok" };
      },
    };

    const page = await mount(
      <SpecsDialog
        bridge={bridge}
        projectSlug="iym"
        projectName="IYM"
        onClose={() => undefined}
      />,
    );
    await flushMacrotasks(MAX_SPEC_DIAGRAMS + 6);

    const figures = [...page.querySelectorAll<HTMLElement>("figure.spec-diagram")];
    expect(figures.length).toBe(MAX_SPEC_DIAGRAMS + 1);
    expect(figures[0]?.dataset.state).toBe("drawn");
    expect(figures[0]?.querySelector("svg text")?.textContent).toBe("Flow OK");
    expect(figures[0]?.querySelector("script")).toBeNull();
    expect(figures[0]?.querySelector("g")?.getAttribute("onclick")).toBeNull();
    expect(renderedInputs[0]).toContain('img: ""');
    expect(initialized[0]).toMatchObject({ securityLevel: "strict", startOnLoad: false, suppressErrorRendering: true });

    expect(figures[1]?.dataset.state).toBe("failed");
    expect(figures[1]?.textContent).toContain("Syntax error in diagram");
    expect(figures[1]?.querySelector(".spec-diagram-source code")?.textContent).toBe("BROKEN");
    expect(document.querySelector('[id^="dspec-diagram-"]')).toBeNull();

    // The 51st diagram (index 50) exceeds MAX_SPEC_DIAGRAMS and shows source without invoking Mermaid.
    const capped = figures[MAX_SPEC_DIAGRAMS];
    expect(capped?.dataset.state).toBe("undrawn");
    expect(capped?.textContent).toContain(`first ${MAX_SPEC_DIAGRAMS} diagrams`);
    expect(renderedInputs.length).toBe(MAX_SPEC_DIAGRAMS);
  });
});

describe("Native Specs & Legacy .specs/ transition coexistence", () => {
  it("defaults to Native Specs when supported while keeping Legacy .specs/ readable via source toggle", async () => {
    const legacy = makeSpecsBridge();
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req): Promise<HostResponse> => {
        if (req.op === "board" && req.call.call === "nativeSpecList") {
          return {
            kind: "board",
            reply: {
              reply: "nativeSpecs",
              specs: [
                {
                  slug: "native-one",
                  title: "Host-Stored Spec",
                  status: "active",
                  priority: "high",
                  objective: "Stored on the host.",
                  progress: {
                    criteriaTotal: 1,
                    criteriaAccepted: 0,
                    criteriaRecheck: 0,
                    tasksTotal: 0,
                    tasksFinished: 0,
                    tasksActive: 0,
                    tasksCancelled: 0,
                  },
                  createdAtMs: 1_700_000_000_000,
                  updatedAtMs: 1_700_000_000_000,
                },
              ],
            },
          };
        }
        if (req.op === "board" && req.call.call === "nativeSpecGet") {
          return {
            kind: "board",
            reply: {
              reply: "nativeSpec",
              spec: {
                slug: "native-one",
                title: "Host-Stored Spec",
                status: "active",
                priority: "high",
                objective: "Stored on the host.",
                bodyMd: "Native details body.",
                milestones: [],
                criteria: [{ seq: 1, text: "First criterion", accepted: false, updatedAtMs: 1_700_000_000_000 }],
                linkedTasks: [],
                linkedMemory: [],
                progress: {
                  criteriaTotal: 1,
                  criteriaAccepted: 0,
                  criteriaRecheck: 0,
                  tasksTotal: 0,
                  tasksFinished: 0,
                  tasksActive: 0,
                  tasksCancelled: 0,
                },
                createdAtMs: 1_700_000_000_000,
                updatedAtMs: 1_700_000_000_000,
              },
            },
          };
        }
        if (req.op === "board" && req.call.call === "nativeSpecImportPreview") {
          return {
            kind: "board",
            reply: {
              reply: "nativeSpecImportPreview",
              preview: {
                sourceLabel: ".specs",
                specs: [],
                unsupportedFiles: [],
                warnings: [],
                skippedPrivateHistory: true,
                totalFilesScanned: 1,
                valid: true,
              },
            },
          };
        }
        return legacy.bridge.request(req);
      },
    };

    const page = await mount(
      <SpecsDialog
        bridge={bridge}
        projectSlug="iym"
        projectName="IYM"
        onClose={() => undefined}
      />,
    );

    // Defaults to Native Specs with Import specs…
    expect(page.querySelector(".ns-detail-title")?.textContent).toBe("Host-Stored Spec");
    expect(page.textContent).toContain("Native details body.");
    expect(page.querySelector(".ns-import-trigger")?.textContent).toBe("Import specs…");

    // Switches cleanly to Legacy .specs/, shows Read-only badge + Import specs… (no Specmint badge or Project specs…)
    const legacyTab = [...page.querySelectorAll<HTMLButtonElement>('[role="tab"]')].find((t) =>
      t.textContent?.includes("Legacy .specs/"),
    );
    expect(legacyTab).toBeDefined();
    await act(async () => {
      legacyTab?.click();
    });
    await flush();
    expect(page.querySelector('button.registry-row[data-spec="auth-flow"]')).not.toBeNull();
    expect(page.querySelector(".specs-status-badge")?.textContent).toBe("Read-only");
    expect(page.textContent).not.toContain("On · core");
    expect([...page.querySelectorAll<HTMLButtonElement>(".specs-viewer-actions button")].map((b) => b.textContent)).toEqual([
      "Import specs…",
      "Refresh",
      "Close",
    ]);

    await act(async () => {
      page.querySelector<HTMLButtonElement>(".ns-import-trigger")?.click();
    });
    await flush();
    expect(page.querySelector(".ns-import-modal")).not.toBeNull();
  });
});
