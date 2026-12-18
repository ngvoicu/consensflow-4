// @vitest-environment jsdom
// Specmint settings retirement (`[NS-05]`): App Settings, Project Settings, and New Project have
// no Specmint On/Off, folder, or variant controls; SpecsDialog keeps Native Specs, Import specs…,
// and read-only Legacy `.specs/` browsing intact without Specmint status badges or setup CTAs.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { HostResponse } from "../bindings/HostResponse";
import type { NativeSpecSummary } from "../bindings/NativeSpecSummary";
import type { NativeSpecView } from "../bindings/NativeSpecView";
import type { SpecsTreeView } from "../bindings/SpecsTreeView";
import type { Bridge } from "../host/bridge";
import type { HostIdentityInfo } from "../host/link";
import { AppSettingsDialog } from "./dialogs/AppSettingsDialog";
import { NewProjectDialog } from "./dialogs/NewProjectDialog";
import { ProjectSettingsDialog } from "./dialogs/ProjectSettingsDialog";
import { SpecsDialog } from "./dialogs/SpecsDialog";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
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

const HOST: HostIdentityInfo = {
  hostId: "h1",
  bootId: "b1",
  os: "macos",
  arch: "aarch64",
  hostname: "mac",
  homeDir: "/Users/demo",
  pathSep: "/",
  capabilities: ["global-rules", "host-capabilities"],
};

const EMPTY_BOARD: BoardView = {
  project: { slug: "p", name: "Proj", dir: "/work/p", description: null, paused: false },
  members: [],
  tasks: [],
  unreadForYou: 0,
  change: 1,
};

describe("Retired Specmint settings controls ([NS-05])", () => {
  it("AppSettingsDialog has only Global rules and Capabilities tabs, with no Specmint controls", async () => {
    const calls: BoardCall[] = [];
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req): Promise<HostResponse> => {
        if (req.op === "board") {
          calls.push(req.call);
          if (req.call.call === "globalRulesGet") {
            return { kind: "board", reply: { reply: "globalRules", settings: { rules: { all: "", roles: [] }, blockMaxBytes: 2500 } } };
          }
        }
        return { kind: "ok" };
      },
    };
    const page = await mount(<AppSettingsDialog bridge={bridge} hostLabel="Local" host={HOST} onClose={() => undefined} />);

    const tabs = [...page.querySelectorAll<HTMLButtonElement>('[role="tab"]')].map((tab) => tab.textContent?.trim());
    expect(tabs).toEqual(["Global rules", "Capabilities"]);
    expect(page.querySelector("#settings-tab-specs")).toBeNull();
    expect(page.querySelector("#settings-panel-specs")).toBeNull();
    expect(page.querySelector('input[name="appSpecsFolder"]')).toBeNull();
    expect(page.querySelector('input[name="appSpecsVariant"]')).toBeNull();
    expect(page.querySelector('input[type="checkbox"]')).toBeNull();
    expect(page.textContent).not.toContain("Specs defaults");
    expect(page.textContent).not.toContain("Specmint");
    expect(page.textContent).not.toContain("Save defaults");
    expect(calls.some((c) => c.call === "specsGet" || c.call === "specsSet")).toBe(false);
  });

  it("ProjectSettingsDialog and NewProjectDialog have no Specs On/Off, folder, or variant controls", async () => {
    const calls: BoardCall[] = [];
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req): Promise<HostResponse> => {
        if (req.op === "board") {
          calls.push(req.call);
          if (req.call.call === "harnesses") {
            return { kind: "board", reply: { reply: "harnesses", harnesses: [] } };
          }
        }
        return { kind: "ok" };
      },
    };

    const settingsPage = await mount(
      <ProjectSettingsDialog bridge={bridge} board={EMPTY_BOARD} onChanged={() => undefined} onClose={() => undefined} />,
    );
    expect([...settingsPage.querySelectorAll("legend")].map((el) => el.textContent)).toEqual(["Leadership", "Team slots"]);
    expect(settingsPage.querySelector('select[name="specsMode"]')).toBeNull();
    expect(settingsPage.querySelector('input[name="specsFolder"]')).toBeNull();
    expect(settingsPage.querySelector('select[name="specsVariant"]')).toBeNull();
    expect(settingsPage.textContent).not.toContain("Specmint");
    expect(settingsPage.textContent).not.toContain("Save specs");
    expect(settingsPage.textContent).not.toContain("Edit specs defaults");

    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();

    const newProjectPage = await mount(
      <NewProjectDialog bridge={bridge} onStarted={() => undefined} onClose={() => undefined} />,
    );
    expect([...newProjectPage.querySelectorAll("legend")].map((el) => el.textContent)).toEqual(["Leadership", "Team slots"]);
    expect(newProjectPage.querySelector('select[name="specsMode"]')).toBeNull();
    expect(newProjectPage.querySelector('input[name="specsFolder"]')).toBeNull();
    expect(newProjectPage.querySelector('select[name="specsVariant"]')).toBeNull();
    expect(newProjectPage.textContent).not.toContain("Specmint");
    expect(calls.some((c) => c.call === "specsGet" || c.call === "projectSpecsSet")).toBe(false);
  });
});

describe("SpecsDialog", () => {
  it("renders Native Specs, offers Import specs…, and browses Legacy .specs/ read-only without Specmint badges or CTAs", async () => {
    const nativeSummary: NativeSpecSummary = {
      slug: "auth-flow",
      title: "Auth Flow",
      status: "active",
      priority: "high",
      objective: "Host-stored native spec.",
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
    };
    const nativeDetail: NativeSpecView = {
      ...nativeSummary,
      bodyMd: "Native spec body.",
      milestones: [],
      criteria: [{ seq: 1, text: "Ships cleanly", accepted: false, updatedAtMs: 1_700_000_000_000 }],
      linkedTasks: [],
      linkedMemory: [],
    };
    const tree: SpecsTreeView = {
      folder: ".specs",
      effective: { on: true, folder: ".specs", variant: "core-html" },
      exists: true,
      truncated: false,
      entries: [{ name: "registry.md", path: "registry.md", kind: "file", size: 42, entries: [] }],
    };
    const calls: BoardCall[] = [];
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req): Promise<HostResponse> => {
        if (req.op !== "board") return { kind: "ok" };
        calls.push(req.call);
        if (req.call.call === "nativeSpecList") {
          return { kind: "board", reply: { reply: "nativeSpecs", specs: [nativeSummary] } };
        }
        if (req.call.call === "nativeSpecGet") {
          return { kind: "board", reply: { reply: "nativeSpec", spec: nativeDetail } };
        }
        if (req.call.call === "nativeSpecImportPreview") {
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
        if (req.call.call === "specsTree") {
          return { kind: "board", reply: { reply: "specsTree", tree } };
        }
        if (req.call.call === "specsFile" && req.call.path === "registry.md") {
          return {
            kind: "board",
            reply: {
              reply: "specsFile",
              file: { folder: ".specs", path: "registry.md", content: "# Legacy Registry", isHtml: false, size: 17, truncated: false },
            },
          };
        }
        return { kind: "ok" };
      },
    };

    const page = await mount(
      <SpecsDialog bridge={bridge} projectSlug="p" projectName="Proj" onClose={() => undefined} />,
    );

    // Native Specs tab renders with Import specs…
    expect(page.querySelector(".ns-detail-title")?.textContent).toBe("Auth Flow");
    const nativeActions = [...page.querySelectorAll<HTMLButtonElement>(".specs-viewer-actions button")].map((b) => b.textContent);
    expect(nativeActions).toEqual(["Import specs…", "Export all", "Refresh", "Close"]);

    // Switch to Legacy .specs/ tab: read-only badge + Import specs…, no Specmint On/Off/variant or Project specs… CTA
    const legacyTab = [...page.querySelectorAll<HTMLButtonElement>('[role="tab"]')].find((t) =>
      t.textContent?.includes("Legacy .specs/"),
    );
    await act(async () => {
      legacyTab?.click();
    });
    await flush();

    expect(page.querySelector(".specs-folder")?.textContent).toBe(".specs");
    expect(page.querySelector(".specs-status-badge")?.textContent).toBe("Read-only");
    expect(page.querySelector(".specs-status-badge")?.getAttribute("data-on")).toBeNull();
    expect(page.textContent).not.toContain("On · core-html");
    expect(page.textContent).not.toContain("Project specs…");
    expect(page.textContent).toContain("Legacy Registry");

    const legacyActions = [...page.querySelectorAll<HTMLButtonElement>(".specs-viewer-actions button")].map((b) => b.textContent);
    expect(legacyActions).toEqual(["Import specs…", "Refresh", "Close"]);

    // Clicking Import specs… from the Legacy .specs/ tab opens the import preview modal directly
    const importBtn = page.querySelector<HTMLButtonElement>(".specs-viewer-actions button.ns-import-trigger");
    await act(async () => {
      importBtn?.click();
    });
    await flush();
    expect(page.querySelector(".ns-import-modal")).not.toBeNull();
    expect(calls).toContainEqual({
      call: "nativeSpecImportPreview",
      source: { kind: "legacyFolder", folder: ".specs" },
      collision: "skipExisting",
    });

    // Archived projects hide Import specs… on both tabs
    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();
    const archivedPage = await mount(
      <SpecsDialog bridge={bridge} projectSlug="p" projectName="Proj" archived onClose={() => undefined} />,
    );
    expect(archivedPage.querySelector(".ns-import-trigger")).toBeNull();
    const archivedLegacyTab = [...archivedPage.querySelectorAll<HTMLButtonElement>('[role="tab"]')].find((t) =>
      t.textContent?.includes("Legacy .specs/"),
    );
    await act(async () => {
      archivedLegacyTab?.click();
    });
    await flush();
    expect(archivedPage.querySelector(".ns-import-trigger")).toBeNull();
    expect([...archivedPage.querySelectorAll<HTMLButtonElement>(".specs-viewer-actions button")].map((b) => b.textContent)).toEqual([
      "Refresh",
      "Close",
    ]);
  });

  it("auto-selects registry.md and switches to sandboxed iframe for SPEC.html in read-only legacy viewer", async () => {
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
      <SpecsDialog bridge={bridge} projectSlug="p" projectName="Proj" onClose={() => undefined} />,
    );
    expect(page.querySelector(".specs-folder")?.textContent).toBe(".specs");
    expect(page.querySelector(".specs-status-badge")?.textContent).toBe("Read-only");
    expect(page.textContent).not.toContain("On · core-html");
    expect(page.textContent).not.toContain("Project specs…");
    expect(page.querySelector(".spec-markdown a.md-link")?.getAttribute("href")).toBe("https://example.com/");

    const htmlBtn = [...page.querySelectorAll<HTMLButtonElement>("button.tree-file")].find((b) =>
      b.textContent?.includes("SPEC.html"),
    );
    await act(async () => {
      htmlBtn?.click();
    });
    await flush();
    const iframe = page.querySelector<HTMLIFrameElement>("iframe.specs-html-frame");
    expect(iframe).not.toBeNull();
    expect(iframe?.getAttribute("sandbox")).toBe("allow-scripts");
    expect(iframe?.getAttribute("srcdoc")).toContain("Inlined Auth");

    await act(async () => {
      page.querySelector<HTMLButtonElement>(".specs-mode-btn")?.click();
    });
    expect(page.querySelector("pre.specs-plain")?.textContent).toContain("Raw Auth");
  });

  it("shows clean Native Specs empty-state guidance without Specmint On/Off or Project specs CTAs", async () => {
    const emptyTree: SpecsTreeView = {
      folder: ".specs",
      effective: { on: false, folder: ".specs", variant: "core" },
      exists: false,
      truncated: false,
      entries: [],
    };
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req): Promise<HostResponse> => {
        if (req.op === "board" && req.call.call === "specsTree") {
          return { kind: "board", reply: { reply: "specsTree", tree: emptyTree } };
        }
        return { kind: "ok" };
      },
    };

    const page = await mount(
      <SpecsDialog bridge={bridge} projectSlug="p" projectName="Proj" onClose={() => undefined} />,
    );
    expect(page.querySelector(".specs-status-badge")?.textContent).toBe("Read-only");
    expect(page.querySelector(".specs-empty")?.textContent).toContain("Native Specs are always available");
    expect(page.querySelector(".specs-empty")?.textContent).toContain("no setup required");
    expect(page.querySelector(".specs-empty")?.textContent).toContain("Import specs…");
    expect(page.textContent).not.toContain("Specmint");
    expect(page.textContent).not.toContain("Turn it on in Project specs");
    expect(page.textContent).not.toContain("Specs defaults");
    expect(page.textContent).not.toContain("Project specs…");
  });
});
