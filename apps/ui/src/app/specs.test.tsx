// @vitest-environment jsdom
// Specmint v3.0.1 app defaults (Settings → Specs defaults), per-project overrides, and SpecsDialog Markdown/HTML viewer.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { HostResponse } from "../bindings/HostResponse";
import type { SpecsSettingsView } from "../bindings/SpecsSettingsView";
import type { SpecsTreeView } from "../bindings/SpecsTreeView";
import type { Bridge } from "../host/bridge";
import { AppSettingsDialog } from "./dialogs/AppSettingsDialog";
import { SpecsDialog } from "./dialogs/SpecsDialog";
import { SpecsSection } from "./dialogs/SpecsSection";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

const bundledSettings = (on = false, folder: string | null = null, variant: "core" | "core-html" | "tdd" | "tdd-html" = "core"): SpecsSettingsView => ({
  app: { on, folder, variant },
  applied: { on, folder: folder ?? ".specs", variant },
  specmint: {
    version: "3.0.1",
    variants: [
      { name: "core", skill: "specmint-core", version: "3.0.1", commit: "f2738c3", about: "Markdown specs", details: "Phased SPEC.md files.", isHtml: false, isTdd: false },
      { name: "core-html", skill: "specmint-core-html", version: "3.0.1", commit: "c6b5992", about: "Interactive HTML spec pages", details: "Rich SPEC.html pages.", isHtml: true, isTdd: false },
      { name: "tdd", skill: "specmint-tdd", version: "3.0.1", commit: "d90a0a4", about: "Test-first Markdown specs", details: "Red-green-refactor Markdown.", isHtml: false, isTdd: true },
      { name: "tdd-html", skill: "specmint-tdd-html", version: "3.0.1", commit: "5408018", about: "Test-first HTML spec pages", details: "TDD + SPEC.html.", isHtml: true, isTdd: true },
    ],
  },
});

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
});

async function mount(element: React.ReactElement): Promise<HTMLElement> {
  const page = document.createElement("div");
  document.body.append(page);
  root = createRoot(page);
  await act(async () => {
    root?.render(element);
  });
  return page;
}

describe("Settings → Specs defaults", () => {
  it("renders bundled v3.0.1 variants and saves updated app defaults", async () => {
    const calls: BoardCall[] = [];
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req): Promise<HostResponse> => {
        if (req.op !== "board") return { kind: "ok" };
        calls.push(req.call);
        if (req.call.call === "specsGet") {
          return { kind: "board", reply: { reply: "specsSettings", settings: bundledSettings(false) } };
        }
        if (req.call.call === "specsSet") {
          return {
            kind: "board",
            reply: { reply: "specsSettings", settings: bundledSettings(req.call.on, req.call.folder, req.call.variant ?? "core") },
          };
        }
        return { kind: "ok" };
      },
    };
    let said = "";
    // Opened as Project settings opens it: on Specs defaults, on a host too old for global rules.
    const page = await mount(
      <AppSettingsDialog bridge={bridge} hostLabel="Local" initialSection="specs" onSaid={(w) => (said = w)} onClose={() => undefined} />,
    );
    expect(page.querySelector("#settings-tab-specs")?.getAttribute("aria-selected")).toBe("true");
    expect(page.querySelector<HTMLElement>("#settings-panel-specs")?.hidden).toBe(false);
    expect(page.querySelector<HTMLElement>("#settings-panel-rules")?.hidden).toBe(true);
    expect(calls.some((call) => call.call === "globalRulesGet")).toBe(false);
    expect(page.textContent).toContain("Specmint v3.0.1");
    expect(page.textContent).toContain("f2738c3");
    expect(page.textContent).toContain("5408018");

    const checkbox = page.querySelector<HTMLInputElement>('input[type="checkbox"]');
    const folderInput = page.querySelector<HTMLInputElement>('input[name="appSpecsFolder"]');
    const tddHtmlRadio = page.querySelector<HTMLInputElement>('input[type="radio"][value="tdd-html"]');
    await act(async () => {
      checkbox?.click();
    });
    await act(async () => {
      if (folderInput) {
        const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
        setter?.call(folderInput, "docs/specs");
        folderInput.dispatchEvent(new Event("input", { bubbles: true }));
      }
      tddHtmlRadio?.click();
    });

    const saveBtn = page.querySelector<HTMLButtonElement>('#settings-panel-specs button[type="submit"]');
    expect(saveBtn?.textContent).toBe("Save defaults");
    expect(saveBtn?.disabled).toBe(false);
    await act(async () => {
      saveBtn?.click();
    });

    expect(calls).toContainEqual({ call: "specsSet", on: true, folder: "docs/specs", variant: "tdd-html" });
    expect(said).toContain("tdd-html in docs/specs");
    expect(page.querySelector('#settings-panel-specs [role="status"]')?.textContent).toContain("tdd-html in docs/specs");
    expect(saveBtn?.disabled).toBe(true);
  });
});

describe("SpecsSection", () => {
  it("saves per-project overrides via projectSpecsSet", async () => {
    const calls: BoardCall[] = [];
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req): Promise<HostResponse> => {
        if (req.op !== "board") return { kind: "ok" };
        calls.push(req.call);
        if (req.call.call === "specsGet") {
          return { kind: "board", reply: { reply: "specsSettings", settings: bundledSettings(true, ".specs", "core") } };
        }
        if (req.call.call === "projectSpecsSet") {
          return {
            kind: "board",
            reply: {
              reply: "projectSpecs",
              project: { slug: "p", name: "Proj", dir: "/p", description: null, paused: false, specs: { on: true, variant: "core-html" } },
              effective: { on: true, folder: ".specs", variant: "core-html" },
            },
          };
        }
        return { kind: "ok" };
      },
    };
    let saved = 0;
    const page = await mount(
      <SpecsSection bridge={bridge} projectSlug="p" hasRunningCoordinator onSaved={() => (saved += 1)} />,
    );
    expect(page.textContent).toContain("Follow app default (on)");

    const modeSelect = page.querySelector<HTMLSelectElement>('select[name="specsMode"]');
    const variantSelect = page.querySelector<HTMLSelectElement>('select[name="specsVariant"]');
    await act(async () => {
      if (modeSelect) {
        modeSelect.value = "on";
        modeSelect.dispatchEvent(new Event("change", { bubbles: true }));
      }
      if (variantSelect) {
        variantSelect.value = "core-html";
        variantSelect.dispatchEvent(new Event("change", { bubbles: true }));
      }
    });
    const saveBtn = page.querySelector<HTMLButtonElement>(".specs-save-row button");
    await act(async () => {
      saveBtn?.click();
    });
    expect(calls).toContainEqual({ call: "projectSpecsSet", on: true, folder: null, variant: "core-html" });
    expect(saved).toBe(1);
    expect(page.textContent).toContain("Running coordinator notified.");
  });
});

describe("SpecsDialog", () => {
  it("auto-selects registry.md and switches to sandboxed iframe for SPEC.html", async () => {
    const tree: SpecsTreeView = {
      folder: ".specs",
      effective: { on: true, folder: ".specs", variant: "core-html" },
      exists: true,
      truncated: false,
      entries: [
        { name: "registry.md", path: "registry.md", kind: "file", size: 42, entries: [] },
        {
          name: "auth",
          path: "auth",
          kind: "dir",
          size: null,
          entries: [{ name: "SPEC.html", path: "auth/SPEC.html", kind: "file", size: 120, entries: [] }],
        },
      ],
    };
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req): Promise<HostResponse> => {
        if (req.op !== "board") return { kind: "ok" };
        if (req.call.call === "specsTree") {
          return { kind: "board", reply: { reply: "specsTree", tree } };
        }
        if (req.call.call === "specsFile" && req.call.path === "registry.md") {
          return {
            kind: "board",
            reply: {
              reply: "specsFile",
              file: { folder: ".specs", path: "registry.md", content: "# Specs Registry\nSee https://example.com", isHtml: false, size: 42, truncated: false },
            },
          };
        }
        if (req.call.call === "specsFile" && req.call.path === "auth/SPEC.html") {
          return {
            kind: "board",
            reply: {
              reply: "specsFile",
              file: {
                folder: ".specs",
                path: "auth/SPEC.html",
                content: "<html><body>Raw Auth</body></html>",
                renderedHtml: "<html><head><style>body{}</style></head><body>Inlined Auth</body></html>",
                isHtml: true,
                size: 120,
                truncated: false,
              },
            },
          };
        }
        return { kind: "ok" };
      },
    };
    const page = await mount(
      <SpecsDialog
        bridge={bridge}
        projectSlug="p"
        projectName="Proj"
        onOpenProjectSettings={() => undefined}
        onClose={() => undefined}
      />,
    );
    expect(page.querySelector(".specs-folder")?.textContent).toBe(".specs");
    expect(page.querySelector(".specs-status-badge")?.textContent).toBe("On · core-html");
    expect(page.querySelector(".spec-markdown a.md-link")?.getAttribute("href")).toBe("https://example.com/");

    const htmlBtn = [...page.querySelectorAll<HTMLButtonElement>("button.tree-file")].find((b) =>
      b.textContent?.includes("SPEC.html"),
    );
    await act(async () => {
      htmlBtn?.click();
    });
    const iframe = page.querySelector<HTMLIFrameElement>("iframe.specs-html-frame");
    expect(iframe).not.toBeNull();
    expect(iframe?.getAttribute("sandbox")).toBe("allow-scripts");
    expect(iframe?.getAttribute("srcdoc")).toContain("Inlined Auth");

    await act(async () => {
      page.querySelector<HTMLButtonElement>(".specs-mode-btn")?.click();
    });
    expect(page.querySelector("pre.specs-plain")?.textContent).toContain("Raw Auth");
  });
});
