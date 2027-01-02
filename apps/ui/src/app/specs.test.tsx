// @vitest-environment jsdom
// Specmint settings retirement (`[NS-05]`): App Settings, Project Settings, and New Project have
// no Specmint On/Off or folder controls; SpecsDialog keeps Native Specs and read-only
// Legacy `.specs/` browsing intact without Specmint status badges or setup CTAs.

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
import { OFFERED_SETS, ruleSetsReply } from "../host/fixtureRules";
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

const EMPTY_BOARD: BoardView = {
  project: { slug: "p", name: "Proj", dir: "/work/p", description: null, paused: false },
  members: [],
  tasks: [],
  unreadForYou: 0,
  defaultTeamDiffering: [],
  change: 1,
};

describe("Retired Specmint settings controls ([NS-05])", () => {
  it("AppSettingsDialog has Rules, Default team, Default Counsel & Consensus, Capabilities, and Quota tabs, with no Specmint controls", async () => {
    const calls: BoardCall[] = [];
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req): Promise<HostResponse> => {
        if (req.op === "board") {
          calls.push(req.call);
          if (req.call.call === "ruleSetsList") {
            return { kind: "board", reply: ruleSetsReply(OFFERED_SETS) };
          }
        }
        return { kind: "ok" };
      },
    };
    const page = await mount(<AppSettingsDialog bridge={bridge} hostLabel="Local" onClose={() => undefined} />);

    const tabs = [...page.querySelectorAll<HTMLButtonElement>('[role="tab"]')].map((tab) => tab.textContent?.trim());
    expect(tabs).toEqual(["Rules", "Default team", "Default Counsel & Consensus", "Capabilities", "Quota"]);
    expect(page.querySelector("#settings-tab-specs")).toBeNull();
    expect(page.querySelector("#settings-panel-specs")).toBeNull();
    expect(page.querySelector('input[name="appSpecsFolder"]')).toBeNull();
    expect(page.querySelector('input[type="checkbox"]')).toBeNull();
    expect(page.textContent).not.toContain("Specs defaults");
    expect(page.textContent).not.toContain("Specmint");
    expect(page.textContent).not.toContain("Save defaults");
  });

  it("ProjectSettingsDialog and NewProjectDialog have no Specs On/Off or folder controls", async () => {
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
    expect(newProjectPage.textContent).not.toContain("Specmint");
  });
});

/** The legacy files are a tab beside the Native Specs, which the dialog opens on. */
async function openLegacyTab(page: ParentNode): Promise<void> {
  await act(async () => {
    [...page.querySelectorAll<HTMLButtonElement>('[role="tab"]')].find((one) => one.textContent === "Legacy .specs/")?.click();
  });
  await flush();
}

describe("SpecsDialog", () => {
  it("renders Native Specs and browses Legacy .specs/ read-only without Specmint badges or CTAs", async () => {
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
      revision: 1,
      bodyMd: "Native spec body.",
      milestones: [],
      criteria: [{ seq: 1, text: "Ships cleanly", accepted: false, updatedAtMs: 1_700_000_000_000 }],
      linkedTasks: [],
      linkedMemory: [],
    };
    const tree: SpecsTreeView = {
      folder: ".specs",
      effective: { on: true, folder: ".specs" },
      exists: true,
      truncated: false,
      entries: [{ name: "registry.md", path: "registry.md", kind: "file", size: 42, entries: [] }],
    };
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req): Promise<HostResponse> => {
        if (req.op !== "board") return { kind: "ok" };
        if (req.call.call === "nativeSpecList") {
          return { kind: "board", reply: { reply: "nativeSpecs", specs: [nativeSummary] } };
        }
        if (req.call.call === "nativeSpecGet") {
          return { kind: "board", reply: { reply: "nativeSpec", spec: nativeDetail } };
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

    // Native Specs tab renders
    expect(page.querySelector(".ns-detail-title")?.textContent).toBe("Auth Flow");
    const nativeActions = [...page.querySelectorAll<HTMLButtonElement>(".specs-viewer-actions button")].map((b) => b.textContent);
    expect(nativeActions).toEqual(["Export all", "Refresh", "Close"]);

    // Switch to Legacy .specs/ tab: read-only badge, no Specmint On/Off or Project specs… CTA
    await openLegacyTab(page);

    expect(page.querySelector(".specs-folder")?.textContent).toBe(".specs");
    expect(page.querySelector(".specs-status-badge")?.textContent).toBe("Read-only");
    expect(page.querySelector(".specs-status-badge")?.getAttribute("data-on")).toBeNull();
    expect(page.textContent).not.toContain("Project specs…");
    expect(page.textContent).toContain("Legacy Registry");

    const legacyActions = [...page.querySelectorAll<HTMLButtonElement>(".specs-viewer-actions button")].map((b) => b.textContent);
    expect(legacyActions).toEqual(["Refresh", "Close"]);
  });

  it("auto-selects registry.md and switches to sandboxed iframe for SPEC.html in read-only legacy viewer", async () => {
    const tree: SpecsTreeView = {
      folder: ".specs",
      effective: { on: true, folder: ".specs" },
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
        // The Native Specs could not be read: the files are read all the same.
        if (req.call.call === "nativeSpecList") {
          return { kind: "error", code: "io", message: "the ledger is busy" };
        }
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
    expect(page.querySelector('[role="alert"]')?.textContent).toContain("the ledger is busy");
    await openLegacyTab(page);
    expect(page.querySelector(".specs-folder")?.textContent).toBe(".specs");
    expect(page.querySelector(".specs-status-badge")?.textContent).toBe("Read-only");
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

  it("keeps the Legacy tab when a refresh of its files fails, and goes back to Specs once they are gone", async () => {
    const file = { name: "notes.md", path: "notes.md", kind: "file" as const, size: 5, entries: [] };
    const tree = (entries: SpecsTreeView["entries"]): HostResponse => ({
      kind: "board",
      reply: { reply: "specsTree", tree: { folder: ".specs", effective: { on: true, folder: ".specs" }, exists: entries.length > 0, truncated: false, entries } },
    });
    let answer = tree([file]);
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req): Promise<HostResponse> => {
        if (req.op !== "board") return { kind: "ok" };
        if (req.call.call === "nativeSpecList") return { kind: "board", reply: { reply: "nativeSpecs", specs: [] } };
        return req.call.call === "specsTree" ? answer : { kind: "ok" };
      },
    };
    const page = await mount(<SpecsDialog bridge={bridge} projectSlug="p" projectName="Proj" onClose={() => undefined} />);
    await openLegacyTab(page);
    const refresh = async () => {
      await act(async () => [...page.querySelectorAll<HTMLButtonElement>("button")].find((one) => one.textContent === "Refresh")?.click());
      await flush();
    };
    const selectedTab = () => page.querySelector('[role="tab"][aria-selected="true"]')?.textContent;

    answer = { kind: "error", code: "io", message: "the folder is busy" };
    await refresh();
    expect(page.querySelector('[role="alert"]')?.textContent).toContain("the folder is busy");
    expect(selectedTab()).toBe("Legacy .specs/");

    answer = tree([]);
    await refresh();
    expect(page.querySelector('[role="tab"]')).toBeNull();
    expect(page.querySelector(".ns-empty-state")).not.toBeNull();
  });

  it("shows clean Native Specs empty-state guidance without Specmint On/Off or Project specs CTAs", async () => {
    const emptyTree: SpecsTreeView = {
      folder: ".specs",
      effective: { on: false, folder: ".specs" },
      exists: false,
      truncated: false,
      entries: [],
    };
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req): Promise<HostResponse> => {
        if (req.op === "board" && req.call.call === "nativeSpecList") {
          return { kind: "board", reply: { reply: "nativeSpecs", specs: [] } };
        }
        if (req.op === "board" && req.call.call === "specsTree") {
          return { kind: "board", reply: { reply: "specsTree", tree: emptyTree } };
        }
        return { kind: "ok" };
      },
    };

    const page = await mount(
      <SpecsDialog bridge={bridge} projectSlug="p" projectName="Proj" onClose={() => undefined} />,
    );
    expect(page.querySelector('[role="tab"]')).toBeNull();
    expect(page.querySelector(".ns-empty-state")?.textContent).toContain("Specs are always available in every thread — no setup or toggle required.");
    expect(page.textContent).not.toContain("Import specs");
    expect(page.textContent).not.toContain("Specmint");
    expect(page.textContent).not.toContain("Turn it on in Project specs");
    expect(page.textContent).not.toContain("Specs defaults");
    expect(page.textContent).not.toContain("Project specs…");
  });
});
